<script>
  // Barras verticais simples (uma por hora ou por dia da semana), com o pico em destaque.
  let { itens, descricao } = $props();
  const maximo = $derived(Math.max(1, ...itens.map((item) => item.total)));
</script>

<div class="picos" role="img" aria-label={descricao}>
  {#each itens as item, i (i)}
    <div class="picos-coluna" title="{item.rotulo}: {item.total}">
      <div class="picos-area"><span class="picos-barra{item.total === maximo && item.total ? ' pico' : ''}" style:height="{Math.max(item.total ? 4 : 1, Math.round((item.total / maximo) * 100))}%"></span></div>
      <small>{item.curto}</small>
    </div>
  {/each}
</div>
