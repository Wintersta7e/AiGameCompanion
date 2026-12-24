import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  answerCommands,
  emitEvent,
  mountComponent,
  settle,
  window,
} from '../test-support/mount.ts';

const ELLIPSIS = '\u{2026}';
const CHECKING = `Checking${ELLIPSIS}`;
const availability = {
  gemini: false,
  claude: false,
  openai: false,
  clis_checked: true,
  claude_where: '',
  openai_where: '',
  gemini_model: 'm',
  gemini_fallback_model: 'f',
  claude_model: '',
  openai_model: '',
};
const backend = { availability };

// What the page asked to have opened: each command with what it carried.
const opened: string[] = [];
// The key store's replies, each held until the test settles it.
const keySaves: { resolve: (value: unknown) => void; reject: (reason: unknown) => void }[] = [];
answerCommands((cmd, args) => {
  if (cmd.startsWith('open_')) {
    opened.push(`${cmd} ${JSON.stringify(args)}`);
    return null;
  }
  switch (cmd) {
    case 'get_settings':
      return {
        scan_on_startup: true,
        minimize_to_tray: true,
        launch_on_startup: false,
        active_provider: 'gemini',
        gemini_model: '',
        save_chats: true,
      };
    case 'available_providers':
      return backend.availability;
    case 'hotkey_status':
      return [];
    case 'set_gemini_key':
      return new Promise((resolve, reject) => {
        keySaves.push({ resolve, reject });
      });
    default:
      return Promise.reject(new Error(`no mock for ${cmd}`));
  }
});

const url = new URL('SettingsModal.svelte', import.meta.url);

// A mouse press on a close control: the focused key field blurs first, which
// starts the key save, then the click lands.
async function typeKeyThenClick(target: HTMLElement, control: string) {
  const input = target.querySelector<HTMLInputElement>('input[type="password"]');
  assert.ok(input, 'no key field');
  input.value = 'invented-key';
  input.dispatchEvent(new window.Event('input', { bubbles: true }) as unknown as Event);
  input.dispatchEvent(new window.FocusEvent('blur') as unknown as Event);
  const button =
    target.querySelector<HTMLButtonElement>(`[aria-label="${CSS.escape(control)}"]`) ??
    [...target.querySelectorAll('button')].find((b) => b.textContent.trim() === control);
  assert.ok(button, `no ${control} button`);
  button.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
}

const isOpen = (target: HTMLElement) => target.querySelector('[role="dialog"]') !== null;

void test('SettingsModal: closing while the key saves waits for the save, then closes', async () => {
  const modal = await mountComponent(url, { open: true });
  await typeKeyThenClick(modal.target, 'Close settings');
  const keySave = keySaves.at(-1);
  assert.equal(keySaves.length, 1, 'the blur did not start one key save');
  assert.equal(isOpen(modal.target), true, 'closed before the key save answered');

  keySave?.resolve({ ...availability, gemini: true });
  await settle();
  assert.equal(isOpen(modal.target), false);
  await modal.unmount();
});

void test('SettingsModal: a key save that fails keeps the modal open with its error', async () => {
  const modal = await mountComponent(url, { open: true });
  await typeKeyThenClick(modal.target, 'Cancel');
  const keySave = keySaves.at(-1);
  assert.equal(keySaves.length, 2, 'the blur did not start one key save');
  assert.equal(isOpen(modal.target), true, 'closed before the key save answered');

  keySave?.reject('the credential store refused the key');
  await settle();
  assert.equal(isOpen(modal.target), true, 'closed although the key was not saved');
  assert.ok(modal.target.textContent.includes('the credential store refused the key'));
  await modal.unmount();
});

void test('SettingsModal: no CLI is called missing before anyone has looked for it', async () => {
  backend.availability = { ...availability, clis_checked: false };
  const modal = await mountComponent(url, { open: true });
  const shown = () => modal.target.textContent;
  const pick = (name: string) =>
    [...modal.target.querySelectorAll('button')].find((b) => b.textContent.trim() === name);
  assert.equal(shown().split(CHECKING).length - 1, 2, 'Claude and Codex');
  assert.doesNotMatch(shown(), /Not found/u);
  assert.equal(pick('Claude')?.title, CHECKING);

  // The backend ends its look around while the window is open.
  backend.availability = { ...availability, claude: true };
  await emitEvent('providers-changed', null);
  assert.match(shown(), /Detected/u);
  assert.equal(shown().match(/Not found/gu)?.length, 1, 'Codex alone');
  assert.doesNotMatch(shown(), /Checking/u);
  assert.equal(pick('Claude')?.disabled, false);
  assert.equal(pick('OpenAI')?.title, 'Not available');
  await modal.unmount();
  backend.availability = availability;
});

void test('SettingsModal: Save chats says that searches and page links are kept too', async () => {
  const modal = await mountComponent(url, { open: true });
  const section = [...modal.target.querySelectorAll('button')].find(
    (b) => b.textContent.trim() === 'Launcher',
  );
  assert.ok(section, 'no Launcher section');
  section.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
  assert.match(modal.target.textContent, /Save chats/u);
  assert.match(
    modal.target.textContent,
    /chat text on this PC, with the searches and page links of answers/u,
  );
  await modal.unmount();
});

const press = async (target: HTMLElement, name: string) => {
  const button = [...target.querySelectorAll('button')].find((b) => b.textContent.trim() === name);
  assert.ok(button, `no ${name} button`);
  button.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
};
// The page's words with the line breaks of its source taken out.
const words = (target: HTMLElement) => target.textContent.replaceAll(/\s+/gu, ' ');

void test("SettingsModal: Google's rules for a Gemini key stand beside the key, with a link", async () => {
  const modal = await mountComponent(url, { open: true });
  const shown = words(modal.target);
  for (const rule of [
    'You must be 18 or older to use the Gemini API.',
    'On the free tier, Google may use what you send to improve its products, and people may read it. Do not send anything personal.',
    'In the European Economic Area, Switzerland and the UK, Google asks for a key with billing.',
  ]) {
    assert.ok(shown.includes(rule), rule);
  }
  opened.length = 0;
  await press(modal.target, "Google's terms");
  assert.deepEqual(opened, ['open_url {"url":"https://aistudio.google.com/docs/terms"}']);
  await modal.unmount();
});

void test('SettingsModal: About names the license, the notices file and whose app this is not', async () => {
  const modal = await mountComponent(url, { open: true });
  await press(modal.target, 'About');
  const shown = words(modal.target);
  for (const statement of [
    'AI Game Companion is open source under the MIT license.',
    'THIRD-PARTY-NOTICES.txt beside the program lists the licenses of the parts it is built from.',
    'This is an independent project. It is not affiliated with Google, Anthropic, OpenAI, Steam or Epic Games.',
  ]) {
    assert.ok(shown.includes(statement), statement);
  }
  await modal.unmount();
});
