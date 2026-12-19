<script>
  // Sessões da conta: onde a pessoa está logada e o botão para encerrar as
  // outras. Vale para qualquer pessoa, não só para a staff.
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  import { executar } from '../../../public/js/acoes.js';
  import { confirmar } from '../../../public/js/confirmacao.js';
  import { carregarSessoes, navegador } from '../../../public/js/sessoes.js';
  import { avisar, enviarJson, formatarData } from '../../../public/js/util.js';

  let { topo = null } = $props();
  const dados = $derived(estado.sessoes);
  const outras = $derived((dados?.sessoes || []).filter((item) => !item.atual));

  async function encerrar(botao, corpo, pergunta) {
    if (pergunta && !(await confirmar(pergunta))) return;
    await executar(botao, async () => {
      const resposta = await enviarJson('/api/sessoes/encerrar', corpo);
      await carregarSessoes();
      avisar('ok', resposta.mensagem);
    });
  }

  const encerrarOutras = (evento) => encerrar(evento.currentTarget, { outras: true }, {
    titulo: 'Encerrar as outras sessões?',
    texto: `${outras.length === 1 ? 'O outro aparelho será desconectado' : `Os outros ${outras.length} aparelhos serão desconectados`} e vai precisar entrar de novo. Este aparelho continua logado.`,
    rotulo: 'Encerrar as outras',
    perigo: true
  });
</script>

<main class="principal">
  {@render topo?.()}
  <div class="ranking">
    <section class="cartao cartao-tabela">
      <header class="cartao-cabecalho">
        <div>
          <h1>Sessões da conta</h1>
          <p class="sub">Aparelhos em que você entrou no site nos últimos 7 dias. Se não reconhecer algum, encerre a sessão dele.</p>
        </div>
        {#if outras.length > 0}<button class="perigo" type="button" onclick={encerrarOutras}>Encerrar as outras</button>{/if}
      </header>
      <BlocoAviso />
      {#if !dados}
        <div class="tabela" aria-busy="true">
          {#each [0, 1] as i (i)}<div class="linha esqueleto"><span></span><span></span><span></span></div>{/each}
        </div>
      {:else}
        {#if dados.semIdentificador}
          <p class="sub sessoes-nota">Você entrou neste aparelho antes de esta tela existir, por isso ele não aparece na lista. Saia da conta e entre de novo para ele passar a aparecer.</p>
        {/if}
        {#if !dados.sessoes.length}
          <div class="vazio"><h3>Nenhuma sessão registrada</h3><p>As próximas entradas no site aparecem aqui.</p></div>
        {:else}
          <ol class="acoes-lista logins-lista">
            {#each dados.sessoes as item (item.id)}
              <li class={item.atual ? 'sessao-atual' : ''}>
                <span class="logins-quem">
                  <strong>{navegador(item.agente)}{#if item.atual}<span class="teste-etiqueta sessao-etiqueta">Este aparelho</span>{/if}</strong>
                  <small>Entrou em {formatarData(item.em)}. Último uso em {formatarData(item.vistaEm)}.</small>
                </span>
                <span class="logins-ip"><code>{item.ip || 'sem IP'}</code></span>
                {#if item.atual}
                  <span class="sub">em uso</span>
                {:else}
                  <button type="button" onclick={(evento) => encerrar(evento.currentTarget, { id: item.id })}>Encerrar</button>
                {/if}
              </li>
            {/each}
          </ol>
        {/if}
      {/if}
    </section>
  </div>
</main>
