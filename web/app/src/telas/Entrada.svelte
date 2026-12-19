<script>
  // Tela de login.
  import Icone from '../comum/Icone.svelte';
  import Marca from '../comum/Marca.svelte';
  import { estado } from '../ponte/estado.svelte.js';

  const erro = new URLSearchParams(location.search).get('erro');
</script>

<main class="entrada">
  <section class="entrada-apresentacao">
    <Marca grande />
    <h1>Suas denúncias, do envio à decisão.</h1>
    <p class="entrada-texto">Abra um caso, envie as provas e acompanhe cada etapa da análise sem precisar abrir o Discord.</p>
  </section>
  <section class="entrada-acesso">
    <div class="entrada-cartao">
      <img class="entrada-logo" src="/logo.webp" alt="Logo de {estado.site.nome}" />
      <h2>Entrar</h2>
      <p>Use a mesma conta do Discord que você usa no servidor.</p>
      {#if erro === 'login'}<div class="aviso erro" role="alert">O login não foi concluído. Tente de novo.</div>{/if}
      {#if erro === 'bloqueado'}<div class="aviso erro" role="alert">Esta conta está bloqueada no bot e não pode entrar no site.</div>{/if}
      <a class="botao primario largo" href="/auth/entrar">Entrar com Discord</a>
      <p class="dica"><Icone nome="cadeado" />O site só lê seu nome e avatar. Sua senha nunca passa por aqui. Ao entrar, você concorda com os termos de serviço.</p>
      <p class="politicas"><a href="/termos.html">Termos</a><a href="/privacidade.html">Privacidade</a><a href="/cookies.html">Cookies</a></p>
    </div>
  </section>
</main>
