<!-- Três linhas cinzas enquanto a lista carrega. -->
<div class="tabela" aria-busy="true">
  {#each [0, 1, 2] as i (i)}<div class="linha esqueleto"><span></span><span></span><span></span></div>{/each}
</div>
