<script>
  // Tela em que o responsável publica e remove os avisos do topo do site.
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  import { DURACOES, TIPOS, publicar, remover } from '../../../public/js/avisos.js';
  import { formatarData } from '../../../public/js/util.js';

  let { topo = null } = $props();
  const avisos = $derived(estado.avisosSite || []);
  const detalhe = (item) => [TIPOS[item.tipo], item.por && `por ${item.por}`, formatarData(item.criadoEm), item.expiraEm ? `sai em ${formatarData(item.expiraEm)}` : 'sem prazo'].filter(Boolean).join(', ');
</script>

<main class="principal">
  {@render topo?.()}
  <div class="avisos-tela">
    <header class="pagina-titulo"><h1>Avisos</h1></header>
    <p class="sub">O aviso aparece no topo do site para todos os membros deste servidor. Cada pessoa pode fechar para si.</p>
    <BlocoAviso />
    <form class="formulario cartao" onsubmit={(evento) => { evento.preventDefault(); publicar(evento.currentTarget); }}>
      <div class="campo">
        <label for="aviso-texto">Texto do aviso</label>
        <textarea
          id="aviso-texto" name="texto" rows="3" maxlength="400" required
          placeholder="Ex.: Manutenção hoje às 23h. As denúncias voltam em seguida."
          value={estado.textoAviso || ''}
          oninput={(evento) => (estado.textoAviso = evento.target.value)}
        ></textarea>
      </div>
      <div class="avisos-opcoes">
        <div class="campo">
          <label for="aviso-tipo">Tipo</label>
          <select id="aviso-tipo" name="tipo">
            {#each Object.entries(TIPOS) as [valor, rotulo] (valor)}<option value={valor}>{rotulo}</option>{/each}
          </select>
        </div>
        <div class="campo">
          <label for="aviso-horas">Fica no ar por</label>
          <select id="aviso-horas" name="horas">
            {#each DURACOES as [horas, rotulo] (horas)}<option value={String(horas)}>{rotulo}</option>{/each}
          </select>
        </div>
      </div>
      <div class="acoes"><button class="primario" type="submit">Publicar aviso</button></div>
    </form>
    <section class="cartao">
      <h2>No ar agora ({avisos.length})</h2>
      {#if avisos.length}
        <ul class="avisos-lista">
          {#each avisos as item (item.id)}
            <li class={item.tipo}>
              <div>
                <p class="texto-livre">{item.texto}</p>
                <small>{detalhe(item)}</small>
              </div>
              <button class="perigo" type="button" onclick={(evento) => remover(evento.currentTarget, item.id)}>Remover</button>
            </li>
          {/each}
        </ul>
      {:else}
        <p class="sub">Nenhum aviso publicado.</p>
      {/if}
    </section>
  </div>
</main>
