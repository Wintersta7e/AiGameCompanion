import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  SEARCH_TOOLTIP,
  searchNoteText,
  searchSwitch,
  shownAnswer,
  type SearchReport,
  type SearchSupport,
} from './search.ts';

// Not the shipped lists: the page has to take whatever the backend tells it.
const SUPPORT: SearchSupport = { can_search: ['gemini'], cannot_search: 'Only the first can.' };

void test('searchSwitch: only a provider the backend names can search, whatever was remembered', () => {
  assert.deepEqual(searchSwitch(SUPPORT, 'gemini', true), {
    able: true,
    on: true,
    tip: SEARCH_TOOLTIP,
  });
  assert.deepEqual(searchSwitch(SUPPORT, 'gemini', false), {
    able: true,
    on: false,
    tip: SEARCH_TOOLTIP,
  });
  for (const wanted of [true, false]) {
    assert.deepEqual(searchSwitch(SUPPORT, 'claude', wanted), {
      able: false,
      on: false,
      tip: 'Only the first can.',
    });
  }
});

void test('SEARCH_TOOLTIP: it names everything that can reach the search service', () => {
  for (const part of [
    "provider's search service",
    'searches the model writes',
    'your question',
    "the game's name",
    'earlier messages',
    'the screenshot',
    'With some models',
    'parts of the chat itself',
  ]) {
    assert.ok(SEARCH_TOOLTIP.includes(part), `the tooltip does not name: ${part}`);
  }
});

void test('searchNoteText: each outcome of a search has its own line, a good one has none', () => {
  const page = { title: 'Foo guide', url: 'https://example.com/foo', host: 'example.com' };
  const found: SearchReport = {
    searched: true,
    queries: ['foo'],
    sources: [page],
    suggestionHtml: '',
    note: 'none',
    hints: false,
  };
  const none = { ...found, searched: false, queries: [], sources: [] };
  const cases: [SearchReport, string][] = [
    [found, ''],
    [{ ...found, sources: [], note: 'queriesOnly' }, 'The search did not name the pages it used.'],
    [none, "Didn't search the web for this answer."],
    [{ ...found, note: 'failed' }, 'A web search failed while this answer was written.'],
    [{ ...none, note: 'failed' }, 'A web search failed while this answer was written.'],
  ];
  for (const [report, line] of cases) assert.equal(searchNoteText(report), line);
});

const FOUND: SearchReport = {
  searched: true,
  queries: ['foo'],
  sources: [{ title: 'Foo guide', url: 'https://example.com/foo', host: 'example.com' }],
  suggestionHtml: '',
  note: 'none',
  hints: false,
};
const TEXT = 'The boss is weak to **fire**.\n\nBring a torch.';
const LIST =
  '- [Foo guide](https://example.com/foo)\n- [Foo map](https://example.org/map_(old)?a=1)';

void test("shownAnswer: the model's own last list of sources is left out", () => {
  for (const head of [
    'Sources:',
    'Sources',
    'SOURCES :',
    'sources: ',
    '## Sources',
    '### **Sources:**',
    '**Sources**:',
    '**Sources:**',
    '__Sources__',
  ]) {
    assert.equal(shownAnswer(`${TEXT}\n\n${head}\n${LIST}`, FOUND), TEXT, head);
  }
  for (const list of [
    `\n${LIST}\n\n`,
    LIST.replaceAll('https:', 'http:'),
    '1. https://example.com/foo\n2) <https://example.org/a>',
    '* [Foo [2026] \\] guide](https://example.com/foo "Foo guide")',
    '- [Foo](https://example.com/foo), [Map](https://example.org/map); https://example.org/b',
    '[Foo](https://example.com/foo)\n\n  + https://example.org/map',
  ]) {
    assert.equal(shownAnswer(`${TEXT}\nSources:\n${list}`, FOUND), TEXT, list);
  }
  const windows = `${TEXT}\n\nSources:\n\n${LIST}\n`.replaceAll('\n', '\r\n');
  assert.equal(shownAnswer(windows, FOUND), TEXT.replaceAll('\n', '\r\n'));
  // Code that ended before the list does not protect it.
  for (const code of ['```js\nfoo()\n```', '- ~~~\n  foo\n  ~~~', '```foo``` is a word']) {
    assert.equal(shownAnswer(`${code}\n\nSources:\n${LIST}`, FOUND), code);
  }
  // Only the last of two goes.
  const twice = `${TEXT}\n\nSources:\n${LIST}`;
  assert.equal(shownAnswer(`${twice}\n\nSources:\n${LIST}`, FOUND), twice);
});

void test('shownAnswer: anything but a plain last list of links stays, and so does a lone one', () => {
  const list = `Sources:\n${LIST}`;
  for (const text of [
    '',
    TEXT,
    // Nothing would be left to read.
    list,
    `\n\n${list}`,
    // Something is said in it or after it.
    `${TEXT}\n\n${list}\n\nGood luck!`,
    `${TEXT}\n\n${list}\n- the wiki`,
    `${TEXT}\n\nSources:\n- [Foo guide](https://example.com/foo) - the best one`,
    `${TEXT}\n\nSources:\n- Foo guide: https://example.com/foo`,
    `${TEXT}\n\nSources: [Foo guide](https://example.com/foo)`,
    `${TEXT}\n\nSources of iron:\n${LIST}`,
    `${TEXT}\n\n${LIST}`,
    // No list, no links to the web, or a picture.
    `${TEXT}\n\nSources:`,
    `${TEXT}\n\nSources:\n-`,
    `${TEXT}\n\nSources:\n- [Foo](foo.md)`,
    `${TEXT}\n\nSources:\n![Foo](https://example.com/foo.png)`,
    // Code.
    `${TEXT}\n\n\`\`\`\n${list}\n\`\`\``,
    `${TEXT}\n\n\`\`\`\n${list}`,
    `${TEXT}\n\n~~~~\n~~~\n${list}`,
    `${TEXT}\n\n    Sources:\n    https://example.com/foo`,
  ]) {
    assert.equal(shownAnswer(text, FOUND), text, text);
  }
});

void test('shownAnswer: without a page to show instead, the list stays', () => {
  const text = `${TEXT}\n\nSources:\n${LIST}`;
  assert.equal(shownAnswer(text, undefined), text);
  assert.equal(shownAnswer(text, { ...FOUND, sources: [], note: 'queriesOnly' }), text);
});

/** `part` over and over, up to the size the backend cuts an answer at. */
const fill = (part: string) => part.repeat(Math.ceil((2 * 1024 * 1024) / part.length));

void test('shownAnswer: the longest answer there can be is read in one go', () => {
  // A search that tries every way to split these would not come back.
  for (const part of [
    '[',
    '[\\[',
    '[a](',
    ' ',
    '- ',
    '\n',
    '#',
    'https://a',
    `${'[\\['.repeat(1300)}\n`,
    `${'https://a'.repeat(450)} b\n`,
  ]) {
    const text = `x\nSources:\n${fill(part)}y`;
    assert.ok(shownAnswer(text, FOUND) === text, `cut: ${part.slice(0, 20)}`);
  }
  for (const part of ['[', ' ', '- ', '> ', '\n', 'a`', '```\n```\n']) {
    const kept = `x\n${fill(part)}y`;
    const text = `${kept}\nSources:\nhttps://example.com`;
    assert.ok(shownAnswer(text, FOUND) === kept, `not cut: ${part}`);
  }
  const links = `x\nSources:\n${fill('- https://example.com/foo\n')}`;
  assert.ok(shownAnswer(links, FOUND) === 'x', 'a long list of links');
});
