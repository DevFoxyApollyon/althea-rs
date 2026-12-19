<script>
  // Página inicial neutra: abre ao clicar na logo. Não pertence a nenhuma área
  // (jogador, staff ou admin). É onde a pessoa escolhe em qual servidor entrar.
  import BlocoAviso from '../comum/BlocoAviso.svelte';
  import Icone from '../comum/Icone.svelte';
  import { estado } from '../ponte/estado.svelte.js';
  import { abrirArea, entrarNoServidor } from '../../../public/js/dados.js';
  import { novidadesDoJogador } from '../../../public/js/novidades.js';
  import { ir } from '../../../public/js/rotas.js';
  import { iniciais, nomeDoSite, nomeDoUsuario, papeisAtuais, podeAbrir } from '../../../public/js/util.js';

  let { topo = null } = $props();
  const papelEm = (papeis) => (papeis.responsavel ? 'Responsável' : papeis.staff ? 'Staff' : 'Jogador');
  const papeis = $derived(papeisAtuais());
  const novidades = $derived(novidadesDoJogador().length);
  const atalhos = $derived([
    {
      titulo: 'Minhas denúncias',
      texto: novidades ? `${novidades} com novidade` : 'As que você abriu ou em que foi citado',
      nomeIcone: 'casa', tom: 'neutro', aoClicar: () => abrirArea('jogador')
    },
    podeAbrir() && { titulo: 'Fazer uma denúncia', texto: 'Relate uma irregularidade no servidor', nomeIcone: 'alerta', tom: 'recusada', aoClicar: () => ir('#/nova') },
    { titulo: 'Chat do servidor', texto: 'Converse com os outros membros', nomeIcone: 'balao', tom: 'neutro', aoClicar: () => ir('#/chat') },
    { titulo: 'Denúncias abertas', texto: 'Veja se você foi citado em alguma', nomeIcone: 'busca', tom: 'neutro', aoClicar: () => ir('#/identificar') },
    papeis.staff && { titulo: 'Painel da staff', texto: 'Fila e casos em atendimento', nomeIcone: 'escudo', tom: 'reivindicacao', aoClicar: () => abrirArea('staff') },
    papeis.responsavel && { titulo: 'Painel do responsável', texto: 'Visão geral, números e configurações', nomeIcone: 'grade', tom: 'analise', aoClicar: () => abrirArea('admin') }
  ].filter(Boolean));
</script>

<main class="principal">
  {@render topo?.()}
  <div class="home">
    <header class="pagina-titulo"><h1>Olá, {nomeDoUsuario().split(/\s+/)[0]}</h1></header>
    <BlocoAviso />

    <section class="cartao">
      <h2>{estado.servidores.length > 1 ? 'Escolha o servidor' : 'Seu servidor'}</h2>
      <div class="servidores">
        {#each estado.servidores as servidor (servidor.id)}
          {@const atual = servidor.id === estado.guildId}
          <button class="servidor-cartao{atual ? ' atual' : ''}" type="button" aria-current={atual ? 'true' : null} onclick={() => entrarNoServidor(servidor.id)}>
            {#if servidor.icone}
              <img class="servidor-icone" src={servidor.icone} alt="" />
            {:else}
              <span class="servidor-icone">{iniciais(servidor.nome.replace(/[^\p{L}\p{N}\s]/gu, ' ').trim() || 'S')}</span>
            {/if}
            <span class="servidor-texto">
              <strong>{servidor.nome}</strong>
              <span>
                <span class="servidor-papel {servidor.papeis.responsavel ? 'responsavel' : servidor.papeis.staff ? 'staff' : ''}">{papelEm(servidor.papeis)}</span>
                {#if servidor.manutencao}<span class="servidor-papel manutencao">Em manutenção</span>{/if}
                {#if atual}<span class="servidor-papel">Você está aqui</span>{/if}
              </span>
            </span>
            <Icone nome="avancar" />
          </button>
        {/each}
      </div>
    </section>

    <section class="cartao">
      <h2>Atalhos em {nomeDoSite()}</h2>
      <div class="home-atalhos">
        {#each atalhos as atalho (atalho.titulo)}
          <button class="acao-rapida {atalho.tom}" type="button" onclick={atalho.aoClicar}>
            <span class="acao-icone"><Icone nome={atalho.nomeIcone} /></span>
            <span class="acao-texto"><strong>{atalho.titulo}</strong><span>{atalho.texto}</span></span>
          </button>
        {/each}
      </div>
    </section>
  </div>
</main>
