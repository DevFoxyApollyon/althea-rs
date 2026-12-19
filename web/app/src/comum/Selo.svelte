<script>
  import { ROTULOS_STATUS } from '../ponte/estado.svelte.js';
  let { status } = $props();
</script>

<span class="selo {status}">{ROTULOS_STATUS[status] || status}</span>
