// Telas que já são componentes Svelte, por rota. As outras ainda vêm de legado/principal.js.
// `pode` recebe os papéis da pessoa no servidor (sem a regra, qualquer um abre).
import AoVivo from './AoVivo.svelte';
import Avisos from './Avisos.svelte';
import Config from './Config.svelte';
import Home from './Home.svelte';
import Identificar from './Identificar.svelte';
import Motivos from './Motivos.svelte';
import Numeros from './Numeros.svelte';
import Ranking from './Ranking.svelte';
import Sessoes from './Sessoes.svelte';
import Sugestoes from './Sugestoes.svelte';

export const TELAS = {
  ranking: { componente: Ranking, pode: (p) => p.staff },
  home: { componente: Home },
  identificar: { componente: Identificar },
  sugestoes: { componente: Sugestoes },
  sessoes: { componente: Sessoes },
  'ao-vivo': { componente: AoVivo, pode: (p) => p.staff },
  numeros: { componente: Numeros, pode: (p) => p.responsavel },
  avisos: { componente: Avisos, pode: (p) => p.responsavel },
  config: { componente: Config, pode: (p) => p.responsavel },
  motivos: { componente: Motivos, pode: (p) => p.staff }
};
