import { mount } from 'svelte';
import App from './App.svelte';

const raiz = document.getElementById('app');
raiz.replaceChildren();
raiz.className = '';
mount(App, { target: raiz });
