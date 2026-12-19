<script>
  // Embute uma parte do site antigo (função que monta o HTML com el()) sem caixa em volta:
  // os nós entram direto no lugar do componente, então o CSS antigo continua valendo.
  // Refaz quando muda algo do estado que a função leu, ou quando alguém chama desenhar().
  import { onMount } from 'svelte';
  import { estado } from './ponte/estado.svelte.js';
  import { redesenho } from './ponte/desenho.svelte.js';
  import { devolver, guardar } from './ponte/preservar.js';

  let { desenhar } = $props();
  let marca;
  let ancora = $state(null);
  let nos = [];

  onMount(() => {
    const comentario = document.createComment('legado');
    marca.replaceWith(comentario);
    ancora = comentario;
    return () => {
      for (const no of nos) no.remove();
      comentario.remove();
    };
  });

  $effect(() => {
    if (!ancora) return;
    redesenho.vez;
    const novos = [desenhar()].flat(Infinity).filter(no => no instanceof Node);
    const antes = guardar(nos);
    for (const no of nos) no.remove();
    for (const no of novos) ancora.before(no);
    nos = novos;
    devolver(antes, novos, estado.detalhe?.denuncia?.id);
  });
</script>

<span bind:this={marca} hidden></span>
