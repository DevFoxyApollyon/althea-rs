<script>
  import Icone from './Icone.svelte';
  import { estado } from '../ponte/estado.svelte.js';
</script>

{#if estado.aviso}
  <div class="aviso {estado.aviso.tipo}" role={estado.aviso.tipo === 'erro' ? 'alert' : 'status'}>
    <span>{estado.aviso.texto}</span>
    <button class="so-icone" type="button" aria-label="Fechar aviso" onclick={() => (estado.aviso = null)}>
      <Icone nome="fechar" />
    </button>
  </div>
{/if}
