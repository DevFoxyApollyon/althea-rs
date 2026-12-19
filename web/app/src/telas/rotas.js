// Telas que já são componentes Svelte, por rota. As outras ainda vêm de legado/principal.js.
// `pode` recebe os papéis da pessoa no servidor (sem a regra, qualquer um abre).
import Ranking from './Ranking.svelte';

export const TELAS = {
  ranking: { componente: Ranking, pode: (p) => p.staff }
};
