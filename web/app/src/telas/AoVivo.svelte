<script>
  // Ao vivo: cada punição que a gamemode aplica aparece na hora. Os dados chegam pelo fluxo
  // /api/eventos (event: punicao), tratado em aoVivo.js (chegouPunicao).
  import Icone from '../comum/Icone.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  import { redesenho } from '../ponte/desenho.svelte.js';
  import { ROTULO_SITUACAO, alternarAvisos, avisosLigados } from '../../../public/js/aoVivo.js';
  import { formatarData } from '../../../public/js/util.js';

  let { topo = null } = $props();
  const dados = $derived(estado.aoVivo?.guildId === estado.guildId ? estado.aoVivo : null);
  const deHoje = $derived.by(() => {
    const hoje = new Date().toDateString();
    return (dados?.punicoes || []).filter((p) => new Date(p.em).toDateString() === hoje && p.situacao === 'aplicada');
  });
  // O aviso fica no localStorage: relê a cada desenhar() (alternarAvisos chama).
  const ligado = $derived((redesenho.vez, avisosLigados()));
  const permissao = $derived((redesenho.vez, 'Notification' in window ? Notification.permission : 'indisponivel'));
</script>

<main class="principal">
  {@render topo?.()}
  <section class="cartao cartao-tabela ao-vivo">
    <header class="cartao-cabecalho">
      <div>
        <h1><span class="ao-vivo-ponto" aria-hidden="true"></span>Ao vivo</h1>
        <p class="sub">Cada punição que a gamemode aplica aparece aqui na hora. Com o aviso ligado, o site avisa em qualquer tela; com o site em segundo plano, vem a notificação do navegador.</p>
      </div>
      <div class="ao-vivo-acoes">
        <button type="button" class={ligado ? 'primario' : ''} aria-pressed={String(ligado)} onclick={alternarAvisos}>
          <Icone nome="sino" />{ligado ? 'Aviso de banimento ligado' : 'Aviso de banimento desligado'}
        </button>
        {#if ligado && permissao === 'denied'}
          <small class="sub">O navegador bloqueou as notificações deste site: os avisos aparecem só com o site aberto.</small>
        {/if}
      </div>
    </header>
    <p class="ao-vivo-resumo">{dados ? `${deHoje.length} aplicada(s) hoje · mostrando as últimas ${dados.punicoes.length}` : 'Carregando…'}</p>
    {#if dados}
      {#if !dados.punicoes.length}
        <p class="sub erros-vazio">Nenhuma punição aplicada pela gamemode ainda. Quando a primeira chegar, aparece aqui.</p>
      {:else}
        <ol class="ao-vivo-lista">
          {#each dados.punicoes as p (p.id)}
            <li class="{p.situacao}{p.nova ? ' nova' : ''}">
              <span class="ao-vivo-icone" aria-hidden="true"><Icone nome={p.tipo === 'cadeia' ? 'cadeado' : 'escudo'} /></span>
              <div>
                <strong>{p.texto}</strong>
                <small>{[ROTULO_SITUACAO[p.situacao], p.aprovadoPor && `enviada por ${p.aprovadoPor}`].filter(Boolean).join(' · ')}</small>
              </div>
              <span class="ao-vivo-quando">
                <time datetime={p.em}>{formatarData(p.em)}</time>
                {#if p.denunciaId}<a href="#/d/{p.denunciaId}">Denúncia</a>{/if}
              </span>
            </li>
          {/each}
        </ol>
      {/if}
    {/if}
  </section>
</main>
