import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerCommands, emitEvent, settle } from '../test-support/mount.ts';

const backend = { savedProvider: '', codex: true, clisChecked: true };
answerCommands((cmd, args) => {
  switch (cmd) {
    case 'get_settings':
      return { active_provider: backend.savedProvider };
    case 'set_active_provider':
      backend.savedProvider = String(args['provider']);
      return null;
    case 'available_providers':
      return {
        gemini: true,
        claude: true,
        openai: backend.codex,
        clis_checked: backend.clisChecked,
        gemini_model: 'm',
        claude_model: '',
        openai_model: '',
      };
    default:
      return Promise.reject(new Error(`no mock for ${cmd}`));
  }
});

const store = (await import(
  new URL('companion.svelte.ts', import.meta.url).href
)) as typeof import('./companion.svelte.ts');

void test('companion store: no provider is missing before the CLIs were looked for', async () => {
  assert.equal(store.getProviderState('gemini'), 'checking', 'no answer has arrived yet');
  store.followProviderChanges();
  Object.assign(backend, { codex: false, clisChecked: false });
  await store.refreshAvailability();
  assert.equal(store.getProviderState('gemini'), 'ready');
  assert.equal(store.getProviderState('openai'), 'checking');

  backend.clisChecked = true;
  await emitEvent('providers-changed', null);
  assert.equal(store.getProviderState('openai'), 'missing');
  backend.codex = true;
  await emitEvent('providers-changed', null);
  assert.equal(store.getProviderState('openai'), 'ready');
});

void test('companion store: a look for the CLIs that ends before the page listens still counts', async () => {
  Object.assign(backend, { codex: false, clisChecked: false });
  await store.refreshAvailability();
  assert.equal(store.getProviderState('openai'), 'checking');

  // The look ends and its event reaches nobody.
  backend.clisChecked = true;
  store.followProviderChanges();
  await settle();
  assert.equal(store.getProviderState('openai'), 'missing');
  backend.codex = true;
});

void test('companion store: a saved pick gives way to a later choice made in the overlay', async () => {
  store.setProvider('claude');
  assert.equal(store.getProvider(), 'claude');
  await emitEvent('providers-changed', null);
  assert.equal(backend.savedProvider, 'claude');
  assert.equal(store.getProvider(), 'claude');

  // The overlay saves another choice and the backend announces it.
  backend.savedProvider = 'openai';
  await emitEvent('providers-changed', null);
  assert.equal(store.getProvider(), 'openai', 'the launcher still shows its own earlier pick');
});
