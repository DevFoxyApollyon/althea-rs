<script>
  // Foto do Discord; se não houver (ou não carregar), as iniciais com a cor da pessoa.
  import { iniciais, tomDe } from '../../../public/js/util.js';
  let { id, nome, url = null, classe = '' } = $props();
  let falhou = $state(false);
  $effect(() => {
    url;
    falhou = false;
  });
</script>

{#if url && !falhou}
  <img class="avatar {classe}" src={url} alt="" loading="lazy" onerror={() => (falhou = true)} />
{:else}
  <span class="avatar {tomDe(id)} {classe}" aria-hidden="true">{iniciais(nome)}</span>
{/if}
