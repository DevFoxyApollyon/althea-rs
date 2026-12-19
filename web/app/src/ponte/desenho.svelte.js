// Ponte do redesenho: no site antigo, mudar o estado e chamar desenhar() refazia a página.
// Aqui o Svelte já atualiza sozinho; desenhar() só avisa as telas antigas embutidas
// (<Legado>), que ainda montam o HTML na mão e leem coisas fora do estado.
export const redesenho = $state({ vez: 0 });

export function desenhar() {
  redesenho.vez += 1;
}

// O começo do site agora é o App.svelte.
export function iniciar() {}
