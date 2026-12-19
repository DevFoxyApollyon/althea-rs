<script>
  // Nome pintado com a cor do cargo da pessoa no servidor, quando houver.
  let { nome, cor = null, children = null } = $props();
  const valida = $derived(/^#[0-9a-f]{6}$/i.test(cor || '') ? cor : null);
</script>

<strong style:color={valida}>{nome}</strong>{@render children?.()}
