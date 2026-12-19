// Testes de tela: o site antigo (/) e o novo (/novo/) num Chromium de verdade, com a API
// simulada a partir de respostas do bot de teste (testes/dados, sem dados reais).
import { defineConfig, devices } from '@playwright/test';

export default defineConfig({
  testDir: 'testes',
  fullyParallel: true,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? 'github' : 'list',
  use: { baseURL: 'http://localhost:4173', serviceWorkers: 'block' },
  webServer: { command: 'node testes/servidor.js', url: 'http://localhost:4173/index.html', reuseExistingServer: !process.env.CI },
  projects: [
    { name: 'computador', use: { ...devices['Desktop Chrome'], viewport: { width: 1366, height: 768 } } },
    { name: 'notebook', use: { ...devices['Desktop Chrome'], viewport: { width: 1024, height: 768 } } },
    { name: 'celular', use: { ...devices['Desktop Chrome'], viewport: { width: 375, height: 812 }, hasTouch: true } }
  ]
});
