<script>
  // Ranking da staff.
  import Avatar from '../comum/Avatar.svelte';
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import CartaoNumero from '../comum/CartaoNumero.svelte';
  import NomeColorido from '../comum/NomeColorido.svelte';
  import { PERIODOS, estado } from '../ponte/estado.svelte.js';
  import { carregarRanking } from '../../../public/js/dados.js';

  // O total de cada staff é o número de denúncias que ele reivindicou: cada caso conta uma
  // vez, em vez de somar reivindicação, análise e decisão.
  let { topo = null } = $props();
  const lista = $derived(estado.ranking?.staff);
  const porCasos = $derived(lista && [...lista].sort((a, b) => b.reivindicacoes - a.reivindicacoes));
  const duracao = (minutos) => minutos === null ? 'sem dado'
    : minutos < 60 ? `${minutos} min` : `${Math.floor(minutos / 60)} h ${minutos % 60} min`;
  const detalhe = (pessoa) => [
    pessoa.qualidade
      ? `Nota ${pessoa.qualidade.media.toFixed(1)}/10 em ${pessoa.qualidade.avaliacoes} ${pessoa.qualidade.avaliacoes === 1 ? 'avaliação' : 'avaliações'}`
      : 'Sem avaliações',
    `reivindica em ${duracao(pessoa.minutosAteReivindicar)}`
  ].join(', ');

  function escolher(chave) {
    estado.periodoRanking = chave;
    estado.ranking = null;
    carregarRanking();
  }
</script>

<main class="principal">
  {@render topo?.()}
  <div class="ranking">
    <section class="cartao cartao-tabela">
      <header class="cartao-cabecalho">
        <div>
          <h2>Ranking da staff</h2>
          <p class="sub">Dados do /rank do Discord. O total é o número de denúncias reivindicadas por cada staff no período.</p>
        </div>
        <div class="areas periodos" role="group" aria-label="Período">
          {#each Object.entries(PERIODOS) as [chave, rotulo] (chave)}
            <button type="button" aria-pressed={String(estado.periodoRanking === chave)} onclick={() => escolher(chave)}>{rotulo}</button>
          {/each}
        </div>
      </header>
      <BlocoAviso />
      {#if estado.ranking?.totais}
        <div class="numeros ranking-resumo">
          <CartaoNumero rotulo="Denúncias hoje" valor={estado.ranking.hoje?.total ?? 0} nomeIcone="documento" tom="reivindicacao" />
          <CartaoNumero rotulo="Pendentes hoje" valor={estado.ranking.hoje?.pendentes ?? 0} nomeIcone="relogio" tom="analise" />
          <CartaoNumero rotulo="Aceitas no período" valor={estado.ranking.totais.aceitas} nomeIcone="visto" tom="aceita" />
          <CartaoNumero
            rotulo="Nota média"
            valor={estado.ranking.qualidade ? `${estado.ranking.qualidade.media.toFixed(1)}/10` : 'sem dados'}
            nomeIcone="trofeu"
            tom="recusada"
          />
        </div>
      {/if}
      {#if !lista}
        <div class="tabela" aria-busy="true">
          {#each [0, 1, 2] as i (i)}<div class="linha esqueleto"><span></span><span></span><span></span></div>{/each}
        </div>
      {:else if !lista.length}
        <div class="vazio">
          <h3>Sem ações neste período</h3>
          <p>Quando a staff atender denúncias, o ranking aparece aqui.</p>
        </div>
      {:else}
        <ol class="ranking-lista">
          {#each porCasos as pessoa, indice (pessoa.id)}
            <li>
              <span class="ranking-posicao">{String(indice + 1)}</span>
              <Avatar id={pessoa.id} nome={pessoa.nome} url={pessoa.avatar} classe="media" />
              <span class="ranking-nome">
                <NomeColorido nome={pessoa.nome} cor={pessoa.cor} /><small>{detalhe(pessoa)}</small>
              </span>
              <dl class="ranking-numeros">
                <div><dt>Total</dt><dd>{String(pessoa.reivindicacoes)}</dd></div>
                <div class="aceita"><dt>Aceitas</dt><dd>{String(pessoa.aceitas)}</dd></div>
                <div class="recusada"><dt>Recusadas</dt><dd>{String(pessoa.recusadas)}</dd></div>
                <div class="analise"><dt>Análises</dt><dd>{String(pessoa.analises)}</dd></div>
              </dl>
            </li>
          {/each}
        </ol>
      {/if}
    </section>
  </div>
</main>
