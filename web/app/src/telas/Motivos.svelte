<script>
  // Motivos de punição da ponte com o jogo: a mesma tabela em todos os servidores.
  // Administradores e responsáveis veem; só o responsável (e o dono do bot) altera.
  // Como no site antigo, o campo só grava no motivo ao sair dele (change): o resumo e o grupo
  // não mudam no meio da digitação.
  import { tick } from 'svelte';
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import Icone from '../comum/Icone.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  import { GRUPOS, descrever, grupoDoMotivo, paraEnvio, salvar } from '../../../public/js/motivos.js';
  import { avisar } from '../../../public/js/util.js';

  let { topo = null } = $props();
  const dados = $derived(estado.motivosPonte);
  const mudou = $derived(dados ? JSON.stringify(dados.edicao) !== dados.salvo : false);
  const grupos = $derived(dados
    ? GRUPOS.map((g) => ({ ...g, itens: dados.edicao.map((m, i) => [m, i]).filter(([m]) => grupoDoMotivo(m) === g.chave) })).filter((g) => g.itens.length > 0)
    : []);

  // Motivo novo no fim da lista: rola até ele e já deixa o nome para digitar.
  async function adicionarMotivo() {
    dados.edicao.push({ nome: '', sinonimos: '', cmd: 'ban', tempo: 1, avisos: 1 });
    await tick();
    const novo = document.querySelector(`.motivo-item[data-indice="${dados.edicao.length - 1}"]`);
    novo?.scrollIntoView({ behavior: 'smooth', block: 'center' });
    novo?.querySelector('.motivo-nome')?.focus({ preventScroll: true });
  }

  function salvarMotivos(evento) {
    const tabela = paraEnvio(dados.edicao);
    if (!tabela.length) return avisar('erro', 'A tabela não pode ficar vazia. Use "Restaurar padrão".');
    salvar(evento.currentTarget, tabela, `A tabela fica com ${tabela.length} motivos e vale para todos os servidores.`);
  }
</script>

{#snippet rotulado(rotulo, classe, controle)}
  <label class="motivo-campo{classe ? ` ${classe}` : ''}"><span>{rotulo}</span>{@render controle()}</label>
{/snippet}

<main class="principal">
  {@render topo?.()}
  {#if !dados}
    {#if estado.aviso}
      <BlocoAviso />
    {:else}
      <div class="caso esqueleto-detalhe" aria-busy="true" aria-label="Carregando os motivos"><span></span><span></span><span></span></div>
    {/if}
  {:else}
    <div class="config">
      <header class="config-topo">
        <div>
          <h1>Motivos de punição</h1>
          <p class="sub">O motivo escrito no aceite da denúncia escolhe a punição enviada ao jogo. A tabela é a mesma em todos os servidores: o que você salvar aqui vale para todos.</p>
          <p class="sub">{dados.propria ? 'Tabela personalizada.' : 'Usando a tabela padrão do bot.'}</p>
          {#if !dados.podeEditar}<p class="sub">Só o responsável adiciona e muda os motivos. Você pode ver a tabela.</p>{/if}
          {#if dados.podeEditar && !dados.podeApagar}<p class="sub">Você pode mudar e adicionar motivos. Apagar ou renomear um motivo é só com o dono do bot.</p>{/if}
        </div>
      </header>
      <section class="cartao">
        <p class="bot-ajuda">Neutro: só visual, para punições que não são ban nem cadeia (ex.: mute já dado no jogo). A denúncia é aceita normalmente, mas nada vai para o jogo; o texto aparece como a punição.</p>
        <p class="bot-ajuda">Vários motivos na mesma denúncia: banimentos somam dias e avisos; permanente (tempo 0) vence tudo e vira /blackban; banimento vence cadeia. Todo motivo vai com [DC] no fim. Os sinônimos também são reconhecidos (ex.: MONEY FARM e MF).</p>
        {#each grupos as g (g.chave)}
          <section class="motivo-grupo {g.chave}">
            <h2 class="motivo-grupo-titulo">{g.titulo}<span class="motivo-grupo-conta">{String(g.itens.length)}</span><small>{g.explica}</small></h2>
            <div class="motivo-lista">
              {#each g.itens as [m, indice] (m)}
                {@const travado = !dados.podeEditar || (m.salvo && !dados.podeApagar)}
                {@const grupo = grupoDoMotivo(m)}
                <article class="motivo-item{grupo === 'ban' ? '' : ` ${grupo}`}" data-indice={String(indice)}>
                  <header class="motivo-topo">
                    <input data-campo="nome" class="motivo-nome" value={m.nome} maxlength="30" aria-label="Motivo" placeholder="Nome do motivo (ex.: DM)" readonly={travado || !dados.podeEditar} title={travado && dados.podeEditar ? 'Só o dono do bot renomeia motivos.' : null} onchange={(e) => (m.nome = e.target.value)} />
                    <span class="motivo-resumo">{descrever(m)}</span>
                    {#if !travado}
                      <button type="button" class="so-icone perigo" title="Apagar motivo" aria-label="Apagar {m.nome || 'motivo'}" onclick={() => dados.edicao.splice(indice, 1)}><Icone nome="lixeira" /></button>
                    {/if}
                  </header>
                  <div class="motivo-campos">
                    {#snippet tipo()}
                      <select disabled={!dados.podeEditar} onchange={(e) => (m.cmd = e.target.value)}>
                        <option value="ban" selected={m.cmd === 'ban'}>Tempban</option>
                        <option value="cadeia" selected={m.cmd === 'cadeia'}>Cadeia</option>
                        <option value="registro" selected={m.cmd === 'registro'}>Neutro</option>
                      </select>
                    {/snippet}
                    {@render rotulado('Tipo', '', tipo)}
                    {#if m.cmd === 'registro'}
                      {#snippet texto()}<input data-campo="texto" value={m.texto || ''} maxlength="60" placeholder="Ex.: Mute 120 min" readonly={!dados.podeEditar} onchange={(e) => (m.texto = e.target.value)} />{/snippet}
                      {@render rotulado('Texto que aparece (opcional)', 'largo', texto)}
                    {:else}
                      {#snippet tempo()}<input data-campo="tempo" type="number" inputmode="numeric" min="0" max="99999" value={String(m.tempo)} readonly={!dados.podeEditar} onchange={(e) => (m.tempo = e.target.value)} />{/snippet}
                      {#snippet avisos()}<input data-campo="avisos" type="number" inputmode="numeric" min="0" max="10" value={String(m.avisos)} readonly={!dados.podeEditar} onchange={(e) => (m.avisos = e.target.value)} />{/snippet}
                      {@render rotulado(m.cmd === 'cadeia' ? 'Minutos' : 'Dias (0 = perm.)', '', tempo)}
                      {@render rotulado('Avisos', '', avisos)}
                    {/if}
                    {#snippet sinonimos()}<input data-campo="sinonimos" value={m.sinonimos} placeholder="Separados por vírgula" readonly={!dados.podeEditar} onchange={(e) => (m.sinonimos = e.target.value)} />{/snippet}
                    {@render rotulado('Sinônimos', 'largo', sinonimos)}
                  </div>
                </article>
              {/each}
            </div>
          </section>
        {/each}
      </section>
      {#if dados.podeEditar}
        <!-- Barra fixa: à esquerda o que mexe na lista; à direita descartar e salvar. -->
        <div class="bot-barra motivos-barra{mudou ? ' ativa' : ''}" role="status">
          <p>{mudou ? 'Mudanças não salvas' : 'Tudo salvo'}</p>
          <div class="motivos-barra-acoes">
            <div class="acoes">
              <button type="button" onclick={adicionarMotivo}>+ Adicionar motivo</button>
              {#if dados.propria && dados.podeApagar}
                <button type="button" class="perigo" onclick={(e) => salvar(e.currentTarget, [], 'Voltar para a tabela padrão do bot em todos os servidores? As mudanças feitas serão perdidas.')}>Restaurar padrão</button>
              {/if}
            </div>
            <div class="acoes">
              {#if mudou}<button type="button" onclick={() => (dados.edicao = JSON.parse(dados.salvo))}>Descartar</button>{/if}
              <button class="primario" type="button" disabled={!mudou} onclick={salvarMotivos}>Salvar motivos</button>
            </div>
          </div>
        </div>
      {/if}
    </div>
  {/if}
</main>
