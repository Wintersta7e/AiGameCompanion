import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Channel } from '@tauri-apps/api/core';
import {
  answerCommands,
  emitEvent,
  mountComponent,
  settle,
  window,
  type CommandHandler,
} from '../test-support/mount.ts';
import { hashHue, rememberAccent } from '../utils/accent.ts';

// The overlay draws each held screenshot on a canvas; happy-dom has neither.
Object.assign(globalThis, {
  createImageBitmap: () => Promise.resolve({ width: 10, height: 10, close: () => undefined }),
});
Object.assign(window.HTMLCanvasElement.prototype, {
  getContext: () => ({ drawImage: () => undefined }),
});

interface Asked {
  question: string;
  /** Everything the page passed to `ask_sage`. */
  args: Record<string, unknown>;
  /** Send one event of the request on its channel, as the backend does. */
  send: (event: Record<string, unknown>) => void;
  finish: () => void;
}
const asked: Asked[] = [];
// The other commands the page sent, in order.
const calls: { cmd: string; args: Record<string, unknown> }[] = [];
const lastCall = (cmd: string) => calls.findLast((call) => call.cmd === cmd)?.args;
const backend: {
  clearRefusal: string | null;
  failing: Set<string>;
  chatView: Record<string, unknown>;
  claude: boolean;
} = {
  // Why the next `clear_chat` is refused; null to clear the chat.
  clearRefusal: null,
  // The commands whose call itself fails, as when the backend does not answer.
  failing: new Set(),
  // What `load_chat` returns: the chat on screen, as the backend shows it.
  chatView: { displayGeneration: 1, exchanges: [], save: { state: 'on' }, notice: null },
  // Whether the Claude CLI is found.
  claude: true,
};
// Each translation request's shot and its reply, held until the test answers.
const translations: {
  shotId: number;
  answer: (text: string, cutShort?: string) => void;
}[] = [];

const answer: CommandHandler = (cmd, args) => {
  switch (cmd) {
    case 'get_settings':
      return { active_provider: 'gemini', hints_first: false, save_chats: true };
    case 'available_providers':
      return {
        gemini: true,
        claude: backend.claude,
        openai: false,
        gemini_model: 'm',
        claude_model: '',
        openai_model: '',
      };
    case 'load_chat':
      return backend.chatView;
    case 'ask_sage': {
      const channel = args['channel'] as Channel<Record<string, unknown>>;
      // Every event of a request carries the chat generation it was admitted under.
      const head = {
        requestId: args['requestId'],
        conversationId: args['conversationId'],
        displayGeneration: backend.chatView['displayGeneration'],
      };
      const send = (event: Record<string, unknown>) => {
        channel.onmessage({ ...head, ...event });
      };
      asked.push({
        question: String(args['question']),
        args,
        send,
        finish: () => {
          send({ kind: 'done' });
        },
      });
      return true;
    }
    case 'shot_png':
      return new ArrayBuffer(4);
    case 'take_shot':
      return { id: 50, slot: args['slot'], width: 10, height: 10, region: false };
    case 'link_game':
      return { ...shownGame, linked: true };
    case 'clear_chat':
      if (backend.clearRefusal !== null) return Promise.reject(new Error(backend.clearRefusal));
      backend.chatView = {
        ...backend.chatView,
        displayGeneration: Number(backend.chatView['displayGeneration']) + 1,
        exchanges: [],
      };
      return backend.chatView;
    case 'drop_shot':
    case 'cancel_sage':
    case 'set_active_provider':
    case 'set_hints_first':
      return null;
    case 'translate_screen':
      return new Promise((resolve) => {
        translations.push({
          shotId: Number(args['shotId']),
          answer: (text, cutShort) => {
            resolve({ text, cut_short: cutShort ?? null });
          },
        });
      });
    default:
      return Promise.reject(new Error(`no mock for ${cmd}`));
  }
};
answerCommands((cmd, args) => {
  calls.push({ cmd, args });
  return backend.failing.has(cmd)
    ? Promise.reject(new Error(`${cmd} did not answer`))
    : answer(cmd, args);
});

const shownGame = {
  hwnd: 21,
  pid: 22,
  exe: 'C:\\Invented\\third.exe',
  title: 'Third Game',
  name: 'Third Game',
};

const overlay = await mountComponent(new URL('Overlay.svelte', import.meta.url), {}, 'overlay');
await emitEvent('overlay-status', {
  hwnd: 1,
  pid: 2,
  exe: 'invented.exe',
  title: 'Invented Game',
  name: 'Invented Game',
  linked: true,
});

const input = (): HTMLInputElement => {
  const found = overlay.target.querySelector<HTMLInputElement>('input.text-input');
  assert.ok(found, 'no question field');
  return found;
};
const type = async (text: string) => {
  input().value = text;
  input().dispatchEvent(new window.Event('input', { bubbles: true }) as unknown as Event);
  await settle();
};
const click = async (button: HTMLButtonElement | undefined) => {
  assert.ok(button, 'no such button');
  button.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
};
const chip = (label: string) =>
  [...overlay.target.querySelectorAll<HTMLButtonElement>('button.chip')].find(
    (b) => b.textContent.trim() === label,
  );
const finishAnswer = async () => {
  asked.at(-1)?.finish();
  await settle();
};

void test('Overlay: a chip sends its own text and keeps the typed draft', async () => {
  await type('my half-typed draft');
  await click(chip('Where do I go next?'));
  assert.equal(asked.at(-1)?.question, 'Where do I go next?');
  assert.equal(input().value, 'my half-typed draft', 'the chip cleared the draft');
  await finishAnswer();

  // The draft itself, sent, is cleared.
  input().dispatchEvent(
    new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }) as unknown as Event,
  );
  await settle();
  assert.equal(asked.at(-1)?.question, 'my half-typed draft');
  assert.equal(input().value, '');
  await finishAnswer();
});

void test('Overlay: Quick ask stages its question only into an empty field', async () => {
  await type('second draft');
  await emitEvent('quick-ask', { take: null });
  assert.equal(input().value, 'second draft', 'Quick ask replaced the draft');

  await type('');
  await emitEvent('quick-ask', { take: null });
  assert.equal(input().value, 'What should I do next here?');
});

// The translate hotkey's screenshot, as the backend reports it once held.
const hotkeyShot = async (take: number, id: number) => {
  await emitEvent('translate-request', { take });
  await emitEvent('shot-held', {
    slot: 'translate',
    take,
    shot: { id, slot: 'translate', width: 10, height: 10, region: false },
    error: null,
  });
};
const translateButton = () =>
  overlay.target.querySelector<HTMLButtonElement>(':scope .translate-actions button') ?? undefined;
const shownText = () => overlay.target.querySelector('.translate-text')?.textContent ?? null;

void test('Overlay: a translation that lands after a newer screenshot is not shown under it', async () => {
  await hotkeyShot(1, 11);
  await click(translateButton());
  assert.deepEqual(
    translations.map((t) => t.shotId),
    [11],
  );

  // The hotkey takes another screenshot while shot 11 is being translated.
  await hotkeyShot(2, 12);
  translations[0]?.answer('TRANSLATION OF SHOT 11');
  await settle();
  assert.equal(shownText(), null, 'the older translation is shown under the newer screenshot');
  assert.equal(translateButton()?.textContent.trim(), 'Translate');

  // Shot 12's own translation is shown.
  await click(translateButton());
  translations[1]?.answer('TRANSLATION OF SHOT 12');
  await settle();
  assert.equal(translations[1]?.shotId, 12);
  assert.equal(shownText(), 'TRANSLATION OF SHOT 12');
});

void test('Overlay: the translate hotkey focuses Translate and asks for its focus ring', async () => {
  const button = translateButton();
  assert.ok(button, 'no Translate button');
  const asks: (FocusOptions | undefined)[] = [];
  const focus = button.focus.bind(button);
  button.focus = (options) => {
    asks.push(options);
    focus(options);
  };
  await emitEvent('translate-request', { take: null });
  assert.ok(document.activeElement === button, 'the focus is not on Translate');
  assert.deepEqual(asks, [{ focusVisible: true }]);
});

void test('Overlay: an earlier translation is not shown under a newer screenshot', async () => {
  const first = translations.length;
  // Shot 20 translated: its text is shown.
  await hotkeyShot(3, 20);
  await click(translateButton());
  translations[first]?.answer('TRANSLATION OF SHOT 20');
  await settle();
  assert.equal(shownText(), 'TRANSLATION OF SHOT 20');

  // Shot 21 sent; the hotkey takes shot 22 while 21 is translated.
  await hotkeyShot(4, 21);
  await click(translateButton());
  await hotkeyShot(5, 22);
  translations[first + 1]?.answer('TRANSLATION OF SHOT 21');
  await settle();
  assert.equal(translations[first + 1]?.shotId, 21);
  assert.equal(shownText(), null, 'a translation of an older shot is shown under shot 22');
  assert.equal(translateButton()?.textContent.trim(), 'Translate');
});

void test('Overlay: turning saving on while an answer streams keeps the answer on screen', async () => {
  const sageText = () =>
    [...overlay.target.querySelectorAll(':scope .msg.sage .bubble')].map((b) =>
      b.textContent.trim(),
    );
  const fromDisk = {
    savedAt: '2026-11-01T10:00:00Z',
    question: 'An older question',
    answer: 'AN OLDER ANSWER',
    provider: 'gemini',
    model: 'm',
    screenshot: false,
  };
  await click(overlay.target.querySelector<HTMLButtonElement>('button.tab') ?? undefined);
  await type('Which way is the exit?');
  input().dispatchEvent(
    new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }) as unknown as Event,
  );
  await settle();
  const request = asked.at(-1);
  assert.equal(request?.question, 'Which way is the exit?');
  request.send({ kind: 'chunk', text: 'THE STREAMED ' });
  await settle();

  // Saving turned on: the saved file is read, so the chat gets a new generation.
  backend.chatView = {
    displayGeneration: 2,
    exchanges: [fromDisk],
    save: { state: 'on' },
    notice: null,
  };
  await emitEvent('saved-chats-changed', null);
  assert.ok(
    sageText().some((text) => text.includes('THE STREAMED')),
    `the streaming answer was dropped: ${JSON.stringify(sageText())}`,
  );

  // The answer ends; the store now holds it beside the exchange read from disk.
  request.send({ kind: 'chunk', text: 'ANSWER' });
  backend.chatView = {
    displayGeneration: 2,
    exchanges: [
      fromDisk,
      { ...fromDisk, question: 'Which way is the exit?', answer: 'THE STREAMED ANSWER' },
    ],
    save: { state: 'on' },
    notice: null,
  };
  request.finish();
  await settle();
  assert.deepEqual(sageText(), ['AN OLDER ANSWER', 'THE STREAMED ANSWER'], 'the reloaded chat');
});

const noteShown = () => overlay.target.textContent.includes('THE ANSWER WAS CUT SHORT');

void test('Overlay: a show over another game keeps no earlier translation', async () => {
  const first = translations.length;
  await hotkeyShot(30, 40);
  await click(translateButton());
  translations[first]?.answer('TRANSLATION OF SHOT 40', 'THE ANSWER WAS CUT SHORT');
  await settle();
  assert.equal(shownText(), 'TRANSLATION OF SHOT 40');
  assert.ok(noteShown());

  await emitEvent('overlay-status', {
    hwnd: 9,
    pid: 8,
    exe: 'other.exe',
    title: 'Other Game',
    name: 'Other Game',
    linked: true,
  });
  await settle();
  assert.equal(shownText(), null, 'the earlier game translation is still shown');
  assert.ok(!noteShown(), 'the earlier game translation note is still shown');
});

const enter = async () => {
  input().dispatchEvent(
    new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }) as unknown as Event,
  );
  await settle();
};
const ask = async (question: string): Promise<Asked> => {
  const before = asked.length;
  await type(question);
  await enter();
  const request = asked.at(-1);
  assert.ok(request && asked.length === before + 1, `"${question}" was not sent`);
  return request;
};
const labelled = (label: string) =>
  [...overlay.target.querySelectorAll('button')].find((b) =>
    (b.getAttribute('aria-label') ?? b.textContent.trim()).startsWith(label),
  );
const lastAnswer = () =>
  [...overlay.target.querySelectorAll('.msg.sage')].at(-1)?.textContent.trim() ?? '';

void test('Overlay: nothing is sent about a window until it is linked', async () => {
  await click(labelled('Chat'));
  backend.chatView = { displayGeneration: 10, exchanges: [], save: { state: 'on' }, notice: null };
  await emitEvent('overlay-status', { ...shownGame, linked: false });
  const before = asked.length;
  await type('Can you see this?');
  await enter();
  await click(labelled('Take screenshot'));
  assert.equal(asked.length, before, 'a question about an unlinked window was sent');
  assert.equal(lastCall('take_shot'), undefined, 'an unlinked window was captured');
  assert.equal(input().disabled, true);
  assert.ok(chip('Where do I go next?') === undefined, 'a question is offered');

  await click(labelled('Link third.exe'));
  assert.deepEqual(lastCall('link_game'), { hwnd: 21, pid: 22 });
  assert.equal(input().disabled, false);
  const linked = await ask('Can you see this now?');
  linked.finish();
  await settle();
});

void test('Overlay: Stop cancels the request and later text is dropped', async () => {
  const request = await ask('Tell me a long story');
  request.send({ kind: 'chunk', text: 'ONCE UPON' });
  await settle();
  await click(labelled('Stop'));
  assert.deepEqual(lastCall('cancel_sage'), { requestId: request.args['requestId'] });
  request.send({ kind: 'chunk', text: ' A TIME' });
  await settle();
  assert.match(lastAnswer(), /ONCE UPON/u);
  assert.doesNotMatch(lastAnswer(), /A TIME/u);
  assert.ok(labelled('Send'), 'no question can be asked after Stop');
});

void test('Overlay: a failed answer shows why and offers nothing to copy', async () => {
  const request = await ask('What is this?');
  request.send({ kind: 'error', message: 'the provider is busy' });
  await settle();
  assert.match(lastAnswer(), /\[error\] the provider is busy/u);
  assert.doesNotMatch(lastAnswer(), /Copy/u);
});

const loads = () => calls.filter((call) => call.cmd === 'load_chat').length;

void test('Overlay: an answer for a chat no longer on screen is not shown', async () => {
  const request = await ask('Which chat is this?');
  const before = loads();
  request.send({ kind: 'chunk', text: 'WRONG CHAT', displayGeneration: 99 });
  assert.equal(loads(), before + 1, 'the stale chat was not reloaded');
  await settle();
  assert.ok(!overlay.target.textContent.includes('WRONG CHAT'));
  request.finish();
  await settle();
});

void test('Overlay: a drawn screenshot goes with one question only', async () => {
  await click(labelled('Take screenshot'));
  const withShot = await ask('What is on screen?');
  assert.equal(withShot.args['shotId'], 50);
  withShot.finish();
  await settle();
  const without = await ask('And now?');
  assert.equal(without.args['shotId'], null, 'the screenshot was sent twice');
  without.finish();
  await settle();
});

void test('Overlay: hints first goes with each question and offers its follow-ups', async () => {
  const plain = await ask('How do I win?');
  assert.equal(plain.args['hints'], false);
  plain.send({ kind: 'chunk', text: 'Use fire.' });
  plain.finish();
  await settle();
  assert.ok(chip('Another hint') === undefined, 'a hint is offered with hints off');

  await click(labelled('Hints first'));
  assert.deepEqual(lastCall('set_hints_first'), { on: true });
  const hinted = await ask('How do I win?');
  assert.equal(hinted.args['hints'], true);
  hinted.send({ kind: 'chunk', text: 'Look up.' });
  hinted.finish();
  await settle();
  await click(chip('Another hint'));
  assert.equal(asked.at(-1)?.question, 'Give me another hint.');
  await finishAnswer();
  await click(chip('Full answer'));
  assert.equal(asked.at(-1)?.question, 'Give me the full answer.');
  await finishAnswer();
  assert.ok(chip('Another hint') === undefined, 'a hint is offered after the full answer');
});

void test('Overlay: a question goes to the provider picked in the list', async () => {
  await click(overlay.target.querySelector<HTMLButtonElement>('.provider-pill') ?? undefined);
  const rows = [...overlay.target.querySelectorAll<HTMLButtonElement>('.prov-row')];
  assert.deepEqual(
    rows.map((row) => row.querySelector('.pname')?.textContent),
    ['Gemini', 'Claude'],
    'a provider that cannot answer is offered',
  );
  await click(rows[1]);
  assert.deepEqual(lastCall('set_active_provider'), { provider: 'claude' });
  const request = await ask('Who are you?');
  assert.equal(request.args['provider'], 'claude');
  request.finish();
  await settle();
});

const shown = () => overlay.target.textContent;

void test('Overlay: New chat clears the chat on screen, or says why it could not', async () => {
  const saved = {
    savedAt: '2026-11-01T10:00:00Z',
    question: 'A saved question',
    answer: 'A SAVED ANSWER',
    provider: 'gemini',
    model: 'm',
    screenshot: false,
  };
  backend.chatView = {
    displayGeneration: 20,
    exchanges: [saved],
    save: { state: 'on' },
    notice: null,
  };
  await emitEvent('overlay-status', { ...shownGame, linked: true });
  assert.match(shown(), /A SAVED ANSWER/u);

  backend.clearRefusal = 'the file is in use';
  await click(labelled('New chat'));
  assert.match(shown(), /the file is in use/u);
  assert.match(shown(), /A SAVED ANSWER/u, 'the chat that was kept is not shown');

  backend.clearRefusal = null;
  const request = await ask('Still there?');
  await click(labelled('New chat'));
  assert.deepEqual(lastCall('cancel_sage'), { requestId: request.args['requestId'] });
  assert.deepEqual(lastCall('clear_chat'), { displayGeneration: 20 });
  request.send({ kind: 'chunk', text: 'LATE TEXT', displayGeneration: 21 });
  await settle();
  assert.doesNotMatch(shown(), /A SAVED ANSWER|the file is in use|LATE TEXT/u);
});

void test('Overlay: the path of the game on screen can be read in full on hover', async () => {
  const exe = `C:\\Invented\\${'a-long-folder-name\\'.repeat(8)}game.exe`;
  await emitEvent('overlay-status', { ...shownGame, exe, linked: true });
  const path = overlay.target.querySelector<HTMLElement>('.game-exe');
  assert.equal(path?.textContent, exe);
  assert.equal(path.title, exe);
});

void test('Overlay: the question field says which game it is about, or what is missing', async () => {
  await emitEvent('target-window-closed', null);
  assert.equal(input().placeholder, 'No game detected');
  assert.equal(input().disabled, true);

  await emitEvent('overlay-status', { ...shownGame, linked: false });
  assert.equal(input().placeholder, 'Link this window to ask Sage');

  await emitEvent('overlay-status', { ...shownGame, linked: true });
  assert.match(input().placeholder, /^Ask Sage about Third Game/u);

  // A window without a name is called by its program.
  await emitEvent('overlay-status', { ...shownGame, exe: 'third.exe', name: '', linked: true });
  assert.match(input().placeholder, /^Ask Sage about third\.exe/u);
});

void test('Overlay: a recap sends no screenshot and keeps the held one for the next question', async () => {
  backend.chatView = {
    displayGeneration: 30,
    exchanges: [
      {
        savedAt: new Date(Date.now() - 24 * 60 * 60 * 1000).toISOString(),
        question: 'An old question',
        answer: 'AN OLD ANSWER',
        provider: 'gemini',
        model: 'm',
        screenshot: false,
      },
    ],
    save: { state: 'on' },
    notice: null,
  };
  await emitEvent('overlay-status', { ...shownGame, linked: true });
  await click(labelled('Take screenshot'));
  const before = asked.length;
  await click(chip('Where was I?'));
  assert.equal(asked.length, before + 1, 'the recap was not sent');
  const recap = asked.at(-1)?.args;
  assert.equal(recap?.['question'], 'Where was I?');
  assert.equal(recap['recap'], true);
  assert.equal(recap['shotId'], null, 'the recap took the screenshot');
  await finishAnswer();

  const next = await ask('And what is this?');
  assert.equal(next.args['recap'], false);
  assert.equal(next.args['shotId'], 50, 'the held screenshot is gone');
  next.finish();
  await settle();
});

void test('Overlay: a question the backend never took says why, and the next one goes', async () => {
  backend.failing.add('ask_sage');
  await type('Is anyone there?');
  await enter();
  assert.match(lastAnswer(), /\[error\].*ask_sage did not answer/u);
  assert.ok(labelled('Send'), 'the panel still waits for the answer');

  backend.failing.delete('ask_sage');
  const request = await ask('And now?');
  request.send({ kind: 'chunk', text: 'HERE AGAIN' });
  request.finish();
  await settle();
  assert.match(lastAnswer(), /HERE AGAIN/u);
});

void test('Overlay: a chat that cannot be loaded shows as none until the next show', async () => {
  assert.match(shown(), /HERE AGAIN/u);
  backend.failing.add('load_chat');
  await emitEvent('overlay-status', { ...shownGame, hwnd: 31, linked: true });
  assert.doesNotMatch(shown(), /HERE AGAIN/u, "another window's chat is still shown");
  assert.equal(input().disabled, true, 'a question can be asked in a chat that is not there');

  backend.failing.delete('load_chat');
  await emitEvent('overlay-status', { ...shownGame, hwnd: 31, linked: true });
  assert.match(shown(), /AN OLD ANSWER/u);
  const request = await ask('Back?');
  request.finish();
  await settle();
});

void test('Overlay: a link that fails leaves the window unlinked and can be tried again', async () => {
  await emitEvent('overlay-status', { ...shownGame, linked: false });
  backend.failing.add('link_game');
  await click(labelled('Link third.exe'));
  assert.equal(input().disabled, true, 'a window that is not linked takes questions');
  assert.equal(input().placeholder, 'Link this window to ask Sage');

  backend.failing.delete('link_game');
  await click(labelled('Link third.exe'));
  assert.ok(labelled('Link third.exe') === undefined, 'the window is not linked');
  assert.equal(input().disabled, false);
});

const panel = () => {
  const found = overlay.target.querySelector<HTMLElement>('.panel');
  assert.ok(found, 'no panel');
  return found;
};
const isBusy = () =>
  panel().classList.contains('busy') && panel().querySelector('.orb.busy') !== null;
const isResting = () =>
  !panel().classList.contains('busy') && panel().querySelector('.orb.rest') !== null;
const show = async (status: Record<string, unknown> = {}) => {
  await emitEvent('overlay-status', { ...shownGame, linked: true, ...status });
};

void test('Overlay: thinking shows until the first words are there, then the panel rests', async () => {
  await show();
  assert.ok(isResting(), 'an idle panel moves');

  const request = await ask('How deep is the well?');
  assert.ok(isBusy(), 'nothing shows that Sage thinks');
  assert.match(lastAnswer(), /Thinking/u);
  request.send({ kind: 'chunk', text: 'Forty' });
  await settle();
  assert.ok(isResting(), 'the panel still moves while the answer is read');
  assert.doesNotMatch(lastAnswer(), /Thinking/u);
  request.finish();
  await settle();

  await ask('And the lake?');
  await click(labelled('Stop'));
  assert.ok(isResting(), 'the panel moves after Stop');

  const first = translations.length;
  await hotkeyShot(60, 70);
  await click(translateButton());
  assert.ok(isBusy(), 'nothing shows that a translation is under way');
  translations[first]?.answer('TRANSLATION OF SHOT 70');
  await settle();
  assert.ok(isResting(), 'the panel moves after the translation');
  await click(labelled('Chat'));
});

const accent = () => document.documentElement.style.getPropertyValue('--accent');

void test('Overlay: a stored color is found by the name the backend cleaned', async () => {
  const trademark = String.fromCodePoint(0x2122);
  const zeroWidthSpace = String.fromCodePoint(0x200b);
  rememberAccent(`Moss${zeroWidthSpace}gate${trademark}:  Keep`, 'oklch(0.74 0.155 29)');

  await show({ name: `Mossgate${trademark}: Keep` });
  assert.equal(accent(), 'oklch(0.74 0.155 29)');

  // A color sent with the game comes before the stored one.
  await show({ name: `Mossgate${trademark}: Keep`, accent: 'oklch(0.74 0.155 200)' });
  assert.equal(accent(), 'oklch(0.74 0.155 200)');

  // A game the launcher never showed has the color of its program.
  await show({ name: 'Papercrown Kingdoms' });
  assert.equal(accent(), hashHue(shownGame.exe));
});

void test('Overlay: a hint chip and the recap send exactly their own text beside a draft', async () => {
  // Saved long enough ago for a recap to be offered.
  backend.chatView = { ...backend.chatView, displayGeneration: 40 };
  await show();
  await type('my half-typed draft');
  await click(chip('Where was I?'));
  assert.equal(asked.at(-1)?.question, 'Where was I?');
  assert.equal(input().value, 'my half-typed draft', 'the recap cleared the draft');
  await finishAnswer();

  if (labelled('Hints first')?.getAttribute('aria-pressed') !== 'true') {
    await click(labelled('Hints first'));
  }
  const hinted = await ask('Which door?');
  hinted.send({ kind: 'chunk', text: 'Look at the floor.' });
  await finishAnswer();
  await type('another draft');
  await click(chip('Another hint'));
  assert.equal(asked.at(-1)?.question, 'Give me another hint.');
  assert.equal(input().value, 'another draft', 'the chip cleared the draft');
  await finishAnswer();
});

void test('Overlay: the panel slides in on a show, but not for a user who wants no motion', async () => {
  let slides = 0;
  Object.assign(panel(), {
    animate: () => {
      slides += 1;
    },
  });
  await show();
  assert.equal(slides, 0, 'the panel moved under reduced motion');

  const { device } = window.happyDOM.settings;
  device.prefersReducedMotion = 'no-preference';
  try {
    await show();
  } finally {
    device.prefersReducedMotion = 'reduce';
  }
  assert.equal(slides, 1);
});

void test('Overlay: the footer names a receiver only while Enter can send to one', async () => {
  const footer = () => overlay.target.querySelector('.footer')?.textContent.trim() ?? '';
  await show({ linked: false });
  assert.doesNotMatch(footer(), /Enter sends/u);
  assert.match(footer(), /nothing saved/u, 'the save status went with it');

  await show();
  assert.match(footer(), /^Enter sends to \S/u);

  // The provider picked above is gone: its name may be cut, so it is on hover too.
  backend.claude = false;
  await show();
  backend.claude = true;
  assert.doesNotMatch(footer(), /Enter sends/u);
  const name = overlay.target.querySelector<HTMLElement>('.prov-name');
  assert.match(name?.textContent ?? '', /^Claude \S+ not available$/u);
  assert.equal(name?.title, name?.textContent);
});
