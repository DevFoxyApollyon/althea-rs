<script>
  // Avaliação do atendimento e números do servidor.
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import CartaoNumero from '../comum/CartaoNumero.svelte';
  import Esqueleto from '../comum/Esqueleto.svelte';
  import GraficoPorDia from '../comum/GraficoPorDia.svelte';
  import Picos from '../comum/Picos.svelte';
  import Selo from '../comum/Selo.svelte';
  import { ROTULOS_STATUS, estado } from '../ponte/estado.svelte.js';
  import { carregarNumeros } from '../../../public/js/dados.js';
  import { DIAS } from '../../../public/js/numeros.js';

  let { topo = null } = $props();
  const numeros = $derived(estado.numeros);
  const duracao = (minutos) => minutos === null || minutos === undefined ? 'sem dado'
    : minutos < 60 ? `${minutos} min` : `${Math.floor(minutos / 60)} h ${minutos % 60} min`;
  const maiorCategoria = $derived(Math.max(1, ...(numeros?.porCategoria || []).map((item) => item.total)));

  // Horários de pico: a faixa de três horas seguidas com mais denúncias, a hora e o dia de pico.
  const picos = $derived.by(() => {
    if (!numeros?.porHora || !numeros.total) return null;
    const horaDePico = numeros.porHora.indexOf(Math.max(...numeros.porHora));
    const diaDePico = numeros.porDiaDaSemana.indexOf(Math.max(...numeros.porDiaDaSemana));
    const soma = (inicio) => [0, 1, 2].reduce((total, passo) => total + numeros.porHora[(inicio + passo) % 24], 0);
    let melhor = 0;
    for (let hora = 1; hora < 24; hora++) if (soma(hora) > soma(melhor)) melhor = hora;
    return {
      texto: `Quando as denúncias chegam, no horário de Brasília. A faixa mais movimentada é das ${melhor}h às ${(melhor + 3) % 24}h, com ${Math.round(soma(melhor) / numeros.total * 100)}% das denúncias; o pico é às ${horaDePico}h e o dia mais cheio é ${DIAS[diaDePico].toLowerCase()}.`,
      porHora: numeros.porHora.map((total, hora) => ({ total, rotulo: `${hora}h`, curto: hora % 3 === 0 ? `${hora}h` : '' })),
      porDia: numeros.porDiaDaSemana.map((total, dia) => ({ total, rotulo: DIAS[dia], curto: DIAS[dia].slice(0, 3) }))
    };
  });

  function escolher(dias) {
    estado.diasNumeros = dias;
    estado.numeros = null;
    carregarNumeros();
  }
</script>

<main class="principal">
  {@render topo?.()}
  <div class="ranking">
    <section class="cartao cartao-tabela">
      <header class="cartao-cabecalho">
        <div>
          <h2>Números do servidor</h2>
          <p class="sub">Volume de denúncias, categorias mais comuns e resultado das análises.</p>
        </div>
        <div class="areas periodos" role="group" aria-label="Período">
          {#each [7, 30, 45] as dias (dias)}
            <button type="button" aria-pressed={String(estado.diasNumeros === dias)} onclick={() => escolher(dias)}>{dias} dias</button>
          {/each}
        </div>
      </header>
      <BlocoAviso />
      {#if !numeros}
        <Esqueleto />
      {:else}
        <div class="numeros ranking-resumo">
          <CartaoNumero rotulo="Denúncias no período" valor={numeros.total} nomeIcone="documento" tom="reivindicacao" />
          <CartaoNumero rotulo="Taxa de denúncias aceitas" valor={numeros.taxaDeAceite === null ? 'sem dado' : `${Math.round(numeros.taxaDeAceite * 100)}%`} nomeIcone="visto" tom="aceita" />
          <CartaoNumero rotulo="Tempo até reivindicar" valor={duracao(numeros.minutosAteReivindicar)} nomeIcone="relogio" tom="analise" />
          <CartaoNumero rotulo="Nota média ({numeros.avaliacoes || 0})" valor={numeros.notaMedia ? `${numeros.notaMedia.toFixed(1)}/10` : 'sem dados'} nomeIcone="estrela" tom="recusada" />
        </div>
        <div class="numeros-bloco">
          <h3>Denúncias por dia</h3>
          {#if numeros.total}<GraficoPorDia porDia={numeros.porDia} />{:else}<p class="sub">Nenhuma denúncia neste período.</p>{/if}
        </div>
        {#if picos}
          <div class="numeros-bloco">
            <h3>Horários de pico</h3>
            <p class="sub">{picos.texto}</p>
            <Picos itens={picos.porHora} descricao="Denúncias por hora do dia" />
            <Picos itens={picos.porDia} descricao="Denúncias por dia da semana" />
          </div>
        {/if}
        {#if numeros.porCategoria.length > 0}
          <div class="numeros-bloco">
            <h3>Por categoria</h3>
            <ul class="categorias-barras">
              {#each numeros.porCategoria as item (item.nome)}
                <li><span class="categoria-nome">{item.nome}</span><span class="categoria-trilho"><span class="categoria-barra" style:width="{Math.max(2, (item.total / maiorCategoria) * 100)}%"></span></span><strong>{String(item.total)}</strong></li>
              {/each}
            </ul>
          </div>
        {/if}
        <div class="numeros-bloco">
          <h3>Por status</h3>
          <div class="status-lista">
            {#each Object.keys(ROTULOS_STATUS).filter((status) => numeros.porStatus[status]) as status (status)}
              <span><Selo {status} /><strong>{String(numeros.porStatus[status])}</strong></span>
            {/each}
          </div>
          <p class="dica">A taxa de denúncias aceitas considera só os casos aceitos e recusados que ainda não foram finalizados.</p>
        </div>
      {/if}
    </section>
  </div>
</main>
