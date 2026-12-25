<script>
  // Configurações do site, editadas pelo responsável: categorias. Valem só para o servidor
  // selecionado. Os campos escrevem direto no objeto em edição (estado.configSite).
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import Icone from '../comum/Icone.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  import { restaurar, salvar } from '../../../public/js/config.js';

  let { topo = null } = $props();
  const edicao = $derived(estado.configSite);
</script>

<main class="principal">
  {@render topo?.()}
  {#if !edicao}
    {#if estado.aviso}
      <BlocoAviso />
    {:else}
      <div class="caso esqueleto-detalhe" aria-busy="true" aria-label="Carregando as configurações"><span></span><span></span><span></span><span></span></div>
    {/if}
  {:else}
    <div class="config">
      <header class="config-topo">
        <div>
          <h1>Configurações</h1>
          <p class="sub">{edicao.personalizada ? 'Este servidor usa configurações próprias.' : 'Este servidor usa o padrão do site. Ao salvar, passa a usar o que estiver aqui.'}</p>
        </div>
        <div class="acoes">
          {#if edicao.personalizada}<button class="perigo" type="button" onclick={(evento) => restaurar(evento.currentTarget)}>Restaurar padrão</button>{/if}
          <button class="primario" type="button" onclick={(evento) => salvar(evento.currentTarget)}>Salvar configurações</button>
        </div>
      </header>
      <BlocoAviso />

      <section class="cartao">
        <h2>Categorias</h2>
        <p class="sub">A categoria é reconhecida pelo motivo da denúncia: vale a primeira da lista que tiver um dos termos. Um termo casa com o começo da palavra, então "slid" pega "slide" e "slidou". Separe os termos por vírgula. O grupo só organiza a lista no formulário de denúncia.</p>
        <div class="config-lista">
          {#each edicao.categorias as item, indice (item)}
            <div class="config-categoria">
              <input type="text" aria-label="Nome da categoria {indice + 1}" placeholder="Nome" maxlength="40" value={item.nome} oninput={(evento) => (item.nome = evento.target.value)} />
              <input type="text" aria-label="Grupo da categoria {indice + 1}" placeholder="Grupo" maxlength="30" value={item.grupo} oninput={(evento) => (item.grupo = evento.target.value)} />
              <input type="text" aria-label="Termos da categoria {indice + 1}" placeholder="termo, outro termo" value={item.termos} oninput={(evento) => (item.termos = evento.target.value)} />
              <select aria-label="Prioridade da categoria {indice + 1}" onchange={(evento) => (item.prioridade = evento.target.value)}>
                <option value="normal" selected={item.prioridade !== 'alta'}>Normal</option>
                <option value="alta" selected={item.prioridade === 'alta'}>Alta prioridade</option>
              </select>
              <button class="so-icone" type="button" aria-label="Remover a categoria {item.nome || indice + 1}" title="Remover a categoria {item.nome || indice + 1}" onclick={() => edicao.categorias.splice(indice, 1)}><Icone nome="fechar" /></button>
            </div>
          {/each}
        </div>
        <button type="button" onclick={() => edicao.categorias.push({ nome: '', grupo: '', prioridade: 'normal', termos: '' })}><Icone nome="mais" />Adicionar categoria</button>
      </section>
    </div>
  {/if}
</main>
