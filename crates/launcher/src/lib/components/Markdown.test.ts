import assert from 'node:assert/strict';
import { test } from 'node:test';
import { answerCommands, mountComponent, settle, window } from '../test-support/mount.ts';

// Opening a link is the only command an answer sends.
const opened: unknown[] = [];
answerCommands((_cmd, args) => {
  opened.push(args['url']);
  return null;
});

const show = (content: string, complete = true) =>
  mountComponent(new URL('./Markdown.svelte', import.meta.url), {
    content,
    complete,
    streaming: !complete,
    plain: false,
    onplain: () => undefined,
  });

void test('Markdown: only a click on an https link of a finished answer opens it', async () => {
  const answer = '[docs](https://a.example/x) [plain](http://a.example) [js](javascript:alert(1))';
  const streaming = await show(answer, false);
  assert.equal(streaming.target.querySelectorAll('button, a').length, 0);
  await streaming.unmount();

  const done = await show(answer);
  const links = [...done.target.querySelectorAll('button, a')];
  assert.deepEqual(
    links.map((link) => link.textContent.trim()),
    ['docs'],
  );
  assert.deepEqual(opened, [], 'a link opened without a click');
  links[0]?.dispatchEvent(new window.MouseEvent('click', { bubbles: true }) as unknown as Event);
  await settle();
  assert.deepEqual(opened, ['https://a.example/x']);
  await done.unmount();
});

void test('Markdown: HTML and images in an answer are shown as text', async () => {
  const image = '![m](https://e.example/p.png)';
  const shown = await show(`<img src=x onerror=alert(1)>\n\n${image}\n\n**bold**`);
  assert.equal(shown.target.querySelectorAll('img, script').length, 0);
  assert.ok(shown.target.textContent.includes('<img src=x onerror=alert(1)>'));
  assert.ok(shown.target.textContent.includes(image));
  assert.equal(shown.target.querySelector('strong')?.textContent.trim(), 'bold');
  await shown.unmount();
});
