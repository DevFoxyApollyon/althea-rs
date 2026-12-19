<script>
  // Sugestões dos jogadores.
  import Avatar from '../comum/Avatar.svelte';
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import Icone from '../comum/Icone.svelte';
  import NomeColorido from '../comum/NomeColorido.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  import { enviarSugestao, responderSugestao } from '../../../public/js/acoes.js';
  import { ROTULOS_SUGESTAO, SELO_DA_SUGESTAO } from '../../../public/js/sugestoes.js';
  import { formatarData, papeisAtuais } from '../../../public/js/util.js';

  let { topo = null } = $props();
  // Só o painel do responsável lista e responde as sugestões de todos.
  const staff = $derived(estado.area === 'admin' && papeisAtuais().responsavel);
  const dados = $derived(estado.sugestoes);
  const pessoas = $derived(dados?.pessoas || {});
</script>

<main class="principal">
  {@render topo?.()}
  <div class="ranking">
    {#if !staff}
      <section class="cartao sugestao-nova">
        <h2>Enviar sugestão</h2>
        <p class="sub">Tem uma ideia para melhorar o servidor? Conte para a administração. Para denunciar um jogador, use "Fazer denúncia".</p>
        <textarea
          id="sugestao"
          aria-label="Sua sugestão"
          placeholder="Descreva a ideia e por que ela ajudaria o servidor"
          maxlength="1000"
          value={estado.textoSugestao}
          oninput={(evento) => (estado.textoSugestao = evento.target.value)}
        ></textarea>
        <div class="acoes">
          <button class="primario" type="button" onclick={(evento) => enviarSugestao(evento.currentTarget)}><Icone nome="enviar" />Enviar sugestão</button>
        </div>
        <p class="dica">Até 3 sugestões por dia. A resposta da administração aparece nesta página.</p>
      </section>
    {/if}
    <BlocoAviso />
    <section class="cartao cartao-tabela">
      <header class="cartao-cabecalho">
        <div>
          <h2>{staff ? 'Sugestões dos jogadores' : 'Minhas sugestões'}</h2>
          <p class="sub">{staff ? 'Marque o andamento e responda. O jogador vê a resposta no site.' : 'Acompanhe o que a administração respondeu.'}</p>
        </div>
      </header>
      {#if !dados}
        <div class="tabela" aria-busy="true">
          {#each [0, 1] as i (i)}<div class="linha esqueleto"><span></span><span></span><span></span></div>{/each}
        </div>
      {:else if !dados.sugestoes.length}
        <div class="vazio">
          <h3>{staff ? 'Nenhuma sugestão recebida' : 'Você ainda não enviou sugestões'}</h3>
          <p>{staff ? 'Quando um jogador enviar, ela aparece aqui.' : 'Use o campo acima para enviar a primeira.'}</p>
        </div>
      {:else}
        <ul class="sugestoes-lista">
          {#each dados.sugestoes as item (item.id)}
            {@const autor = pessoas[item.autorId]}
            <li class="sugestao">
              <header>
                {#if staff}<Avatar id={item.autorId} nome={autor?.nome || 'Jogador'} url={autor?.avatar} />{/if}
                <div>
                  {#if staff}<NomeColorido nome={autor?.nome || 'Jogador'} cor={autor?.cor} />{/if}
                  <time datetime={item.criadaEm}>{formatarData(item.criadaEm)}</time>
                </div>
                <span class="selo {SELO_DA_SUGESTAO[item.status]}">{ROTULOS_SUGESTAO[item.status]}</span>
              </header>
              <p class="texto-livre">{item.texto}</p>
              {#if !staff && item.resposta}
                <div class="sugestao-retorno">
                  <strong>Resposta de {pessoas[item.respondidaPor]?.nome || 'staff'}</strong>
                  <p class="texto-livre">{item.resposta}</p>
                </div>
              {/if}
              {#if staff}
                <form class="sugestao-resposta" onsubmit={(evento) => evento.preventDefault()}>
                  <select name="status" aria-label="Status da sugestão">
                    {#each Object.entries(ROTULOS_SUGESTAO) as [valor, rotulo] (valor)}
                      <option value={valor} selected={valor === item.status}>{rotulo}</option>
                    {/each}
                  </select>
                  <input type="text" name="resposta" aria-label="Resposta" placeholder="Resposta para o jogador (opcional)" maxlength="1000" value={item.resposta} />
                  <button type="submit" onclick={(evento) => responderSugestao(evento.currentTarget, item.id, evento.currentTarget.form)}>Salvar</button>
                </form>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </section>
  </div>
</main>
