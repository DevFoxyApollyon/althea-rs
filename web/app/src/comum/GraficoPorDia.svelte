<script>
  // Gráfico de barras em SVG: uma barra por dia, com o total no título.
  let { porDia } = $props();
  const largura = 720;
  const altura = 190;
  const base = altura - 24;
  const maximo = $derived(Math.max(1, ...porDia.map((item) => item.total)));
  const passo = $derived(largura / Math.max(1, porDia.length));
  const cada = $derived(Math.ceil(porDia.length / 8));
  const barras = $derived(porDia.map((item, indice) => {
    const [, mes, dia] = item.dia.split('-');
    return { item, indice, dia, mes, h: Math.max(item.total ? 3 : 1, (item.total / maximo) * (base - 14)) };
  }));
</script>

<svg viewBox="0 0 {largura} {altura}" class="grafico" role="img" aria-label="Denúncias por dia; pico de {maximo}">
  {#each barras as b (b.indice)}
    <rect x={String(b.indice * passo + passo * 0.14)} y={String(base - b.h)} width={String(passo * 0.72)} height={String(b.h)} rx="2" class={b.item.total ? 'barra' : 'barra vazia'}><title>{b.dia}/{b.mes}: {b.item.total}</title></rect>
    {#if b.indice % cada === 0}
      <text x={String(b.indice * passo + passo / 2)} y={String(altura - 6)} text-anchor="middle">{b.dia}/{b.mes}</text>
    {/if}
  {/each}
</svg>
