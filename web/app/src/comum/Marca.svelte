<script>
  // Logo e nome do servidor.
  import { nomeDoSite } from '../../../public/js/util.js';
  let { grande = false } = $props();
  // nomeDoSite lê o estado reativo: muda junto com o servidor escolhido.
  const nome = $derived(nomeDoSite());
</script>

<a class="marca{grande ? ' grande' : ''}" href="#/home" title="{nome}: escolher o servidor">
  <img class="marca-logo" src="/logo-112.webp" alt="" />
  <span class="marca-texto"><strong>{nome}</strong><span>Portal de denúncias</span></span>
</a>
