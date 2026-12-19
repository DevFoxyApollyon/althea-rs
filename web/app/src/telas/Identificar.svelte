<script>
  // Denúncias abertas a todos, em que o acusado pode se identificar.
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import Esqueleto from '../comum/Esqueleto.svelte';
  import Icone from '../comum/Icone.svelte';
  import Selo from '../comum/Selo.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  import { identificarSe } from '../../../public/js/acoes.js';
  import { ir } from '../../../public/js/rotas.js';
  import { formatarData, numeroDoCaso } from '../../../public/js/util.js';

  let { topo = null } = $props();
  const dados = $derived(estado.naoIdentificadas);
  // As que batem com o ID da pessoa sobem para o topo.
  const ordenada = $derived([...(dados?.denuncias || [])].sort((a, b) => Number(b.ehVoce) - Number(a.ehVoce)));
  const detalhe = (d) => [d.motivo || d.categoria, d.platform, d.acusados > 1 && `${d.identificados} de ${d.acusados} identificados`].filter(Boolean).join(', ');
</script>

<main class="principal">
  {@render topo?.()}
  <div class="ranking">
    <section class="cartao cartao-tabela">
      <header class="cartao-cabecalho">
        <div>
          <h2>Denúncias abertas</h2>
          <p class="sub">Denúncias dos últimos 45 dias, em qualquer situação, em que algum acusado ainda não está ligado a uma conta do Discord. Qualquer membro pode abrir e falar. Se o ID acusado for o seu, identifique-se.</p>
        </div>
      </header>
      {#if dados}
        <p class="identidade{dados.minhaConta ? '' : ' sem-id'}">
          <Icone nome="usuario" />
          {#if dados.minhaConta}
            <span>Seu ID no servidor: <strong>{dados.minhaConta}</strong>. O botão "Sou eu" aparece nas denúncias contra esse ID.</span>
          {:else}
            <span>Seu apelido no servidor não tem o ID da conta. Use /menu dentro do jogo para corrigir; sem ele não dá para se identificar como acusado.</span>
          {/if}
        </p>
      {/if}
      <BlocoAviso />
      {#if !dados}
        <Esqueleto />
      {:else if !ordenada.length}
        <div class="vazio">
          <h3>Nenhuma denúncia aberta</h3>
          <p>Todas as denúncias dos últimos 45 dias já têm os acusados identificados.</p>
        </div>
      {:else}
        <div class="tabela" role="list">
          {#each ordenada as denuncia (denuncia.id)}
            <div class="linha identificar{denuncia.ehVoce ? ' voce' : ''}" role="listitem">
              <span class="celula caso-ref"><strong>{numeroDoCaso(denuncia.id)}</strong><span>{formatarData(denuncia.dataCriacao)}</span></span>
              <span class="celula caso-motivo">
                <span class="plataforma"><Icone nome={denuncia.platform === 'Mobile' ? 'celular' : 'monitor'} /></span>
                <span class="celula-texto"><strong>Acusado {denuncia.acusado}</strong><span>{detalhe(denuncia)}</span></span>
              </span>
              <span class="celula caso-status"><Selo status={denuncia.status} /></span>
              <span class="identificar-acoes">
                {#if denuncia.ehVoce}
                  <button class="primario" type="button" onclick={(evento) => identificarSe(evento.currentTarget, denuncia)}>Sou eu</button>
                {/if}
                <button type="button" onclick={() => ir(`#/d/${denuncia.id}`)}>Abrir</button>
              </span>
            </div>
          {/each}
        </div>
      {/if}
    </section>
  </div>
</main>
