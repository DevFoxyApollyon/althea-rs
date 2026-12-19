<script>
  import Icone from './Icone.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  let { rotulo, valor, nomeIcone, tom, filtro = null } = $props();
</script>

{#snippet conteudo()}
  <span class="numero-icone {tom}"><Icone nome={nomeIcone} /></span>
  <span class="numero-texto"><strong>{String(valor)}</strong><span>{rotulo}</span></span>
{/snippet}

{#if filtro}
  <button
    class="numero"
    type="button"
    aria-pressed={String(filtro !== 'todos' && estado.filtro === filtro)}
    onclick={() => (estado.filtro = estado.filtro === filtro ? 'todos' : filtro)}
  >
    {@render conteudo()}
  </button>
{:else}
  <div class="numero">{@render conteudo()}</div>
{/if}
