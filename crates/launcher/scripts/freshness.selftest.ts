// Self-test of the freshness report: a planted repository and recorded
// replies, each case with the rows it must print. Nothing is fetched.
//
//   node crates/launcher/scripts/freshness.selftest.ts
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { report, TOOL_SOURCES } from './freshness.ts';

// A body, a status without one, or the error the request ends with.
type Reply = string | number | Error;

interface Case {
  readonly name: string;
  // Files and replies that differ from the up-to-date ones; null plants no file.
  readonly files?: Readonly<Record<string, string | null>>;
  readonly replies?: Readonly<Record<string, Reply>>;
  readonly expect: number;
  // Lines the report must hold.
  readonly says: readonly string[];
  // Lines the job summary must hold.
  readonly summary?: readonly string[];
}

const TODAY = '2026-03-20';
const TOKEN = 'planted-token';
const COMMIT = '0'.repeat(40);
const API = 'https://api.github.com/repos';
const RUST = 'https://static.rust-lang.org/dist/channel-rust-stable.toml';
const NODE = 'https://nodejs.org/dist/index.json';
const NODE_ENDS = 'https://raw.githubusercontent.com/nodejs/Release/main/schedule.json';
const IMAGES = 'https://raw.githubusercontent.com/actions/runner-images/main/README.md';
const MANIFESTS = `https://raw.githubusercontent.com/taiki-e/install-action/${COMMIT}/manifests`;
const TYPOS = `${API}/crate-ci/typos/releases/latest`;
const CYCLONEDX = `${API}/CycloneDX/cyclonedx-rust-cargo/releases?per_page=30`;

// cargo's version stands before rustc's, as in the real file.
const channel = (version: string, date: string): string =>
  [
    'manifest-version = "2"',
    `date = "${date}"`,
    '',
    '[pkg.cargo]',
    'version = "0.1.2 (planted)"',
    '',
    '[pkg.rustc]',
    `version = "${version} (planted)"`,
    '',
    '[pkg.rustfmt]',
    'version = "3.4.5 (planted)"',
    '',
  ].join('\n');
const nodeIndex = (version: string, date: string): string =>
  JSON.stringify([
    { version: 'v9.9.9', date: '2026-03-19' },
    { version: `v${version}`, date },
    { version: 'v8.0.1', date: '2025-01-01' },
  ]);
const nodeEnds = (end: string): string =>
  JSON.stringify({ v8: { end }, v9: { end: '2030-01-01' } });
const release = (tag: string, date: string): Record<string, unknown> => ({
  tag_name: tag,
  published_at: `${date}T10:00:00Z`,
});
const latest = (tag: string, date: string): string => JSON.stringify(release(tag, date));
const images = (...rows: string[]): string =>
  ['| Image | Architecture | Label |', '|---|---|---|', ...rows].join('\n');

const FILES: Readonly<Record<string, string>> = {
  'rust-toolchain.toml': '[toolchain]\nchannel = "1.2.3"\n',
  '.nvmrc': '8.1.0\n',
  'scripts/ci-tools.env': [
    '# planted',
    ...TOOL_SOURCES.map((source) => `${source.key}=1.0.0`),
    'XWIN_SDK_VERSION=10.0.1',
    '',
  ].join('\n'),
  '.github/workflows/ci.yml': [
    'jobs:',
    '  a:',
    '    runs-on: linux-24.04',
    '    steps:',
    `      - uses: taiki-e/install-action@${COMMIT} # v2`,
    '  b:',
    '    runs-on: linux-24.04',
    '',
  ].join('\n'),
};

// Every pin is the newest release, and none of them is new.
const REPLIES: Readonly<Record<string, Reply>> = {
  [RUST]: channel('1.2.3', '2026-01-10'),
  [NODE]: nodeIndex('8.1.0', '2026-01-11'),
  [NODE_ENDS]: nodeEnds('2026-04-19'),
  [IMAGES]: images('| Linux 24.04 | x64 | `linux-latest` or `linux-24.04` |'),
  ...Object.fromEntries(
    TOOL_SOURCES.flatMap((source): [string, string][] => [
      [`${API}/${source.repo}/releases/latest`, latest('v1.0.0', '2026-01-12')],
      [`${MANIFESTS}/${source.manifest ?? 'none'}.json`, '{"1.0.0":{}}'],
    ]),
  ),
  // The repository releases other things too; drafts and prereleases do not count.
  [CYCLONEDX]: JSON.stringify([
    release('another-tool-9.0.0', '2026-03-18'),
    { ...release('cargo-cyclonedx-3.0.0', '2026-03-17'), draft: true },
    { ...release('cargo-cyclonedx-2.0.0', '2026-03-16'), prerelease: true },
    release('cargo-cyclonedx-1.0.0', '2026-01-13'),
  ]),
};

// Rust, Node, each tool and the one runner label.
const PINS = TOOL_SOURCES.length + 3;
const checked = (answered: number): string =>
  `checked ${String(answered)} of ${String(PINS)} pins on ${TODAY}`;
const refused = new Error('fetch failed', {
  cause: Object.assign(new Error('refused'), { code: 'ECONNREFUSED' }),
});
const timedOut = new DOMException('too slow', 'TimeoutError');

const cases: readonly Case[] = [
  {
    name: 'every pin up to date',
    expect: 0,
    says: [
      '| Rust | 1.2.3 | 1.2.3 | 2026-01-10 | 0 | - |',
      '| Node | 8.1.0 | 8.1.0 | 2026-01-11 | 0 | end of life 2026-04-19, in 30 days |',
      '| TYPOS | 1.0.0 | 1.0.0 | 2026-01-12 | 0 | in the pinned install-action manifest |',
      '| GITLEAKS | 1.0.0 | 1.0.0 | 2026-01-12 | 0 | installed by curl with a checksum |',
      '| CARGO_CYCLONEDX | 1.0.0 | 1.0.0 | 2026-01-13 | 0 | in the pinned install-action manifest |',
      '| XWIN_SDK_VERSION | 10.0.1 | - | - | - | not checked |',
      '| XWIN_CRT_VERSION | - | - | - | - | not checked |',
      '| runner label | linux-24.04 | linux-24.04 | n/a | n/a | listed |',
      checked(PINS),
    ],
  },
  {
    name: 'pins behind',
    replies: {
      [RUST]: channel('1.3.0', '2026-03-01'),
      [NODE]: nodeIndex('8.2.0', '2026-03-10'),
      [TYPOS]: latest('v1.1.0', '2026-02-20'),
    },
    expect: 0,
    says: [
      '| Rust | 1.2.3 | 1.3.0 | 2026-03-01 | 19 | - |',
      '| Node | 8.1.0 | 8.2.0 | 2026-03-10 | 10 | end of life',
      '| TYPOS | 1.0.0 | 1.1.0 | 2026-02-20 | 28 | not in the pinned install-action manifest |',
      checked(PINS),
    ],
  },
  {
    name: 'a release cools for seven days',
    replies: {
      [RUST]: channel('1.3.0', '2026-03-14'),
      [TYPOS]: latest('v1.1.0', '2026-03-13'),
    },
    expect: 0,
    says: [
      '| Rust | 1.2.3 | 1.3.0 | 2026-03-14 | 6 | cooling (released 6 days ago) |',
      '| TYPOS | 1.0.0 | 1.1.0 | 2026-03-13 | 7 | not in the pinned install-action manifest |',
    ],
  },
  {
    name: 'a Node line past its end of life',
    replies: { [NODE_ENDS]: nodeEnds('2026-03-10') },
    expect: 0,
    says: ['| Node | 8.1.0 | 8.1.0 | 2026-01-11 | 0 | end of life 2026-03-10, in -10 days |'],
  },
  {
    name: 'a runner label with a newer one, numbers compared as numbers',
    replies: {
      [IMAGES]: images(
        '| Linux 100.04 | x64 | `linux-100.04` |',
        '| Linux 26.04 | x64 | `linux-26.04` |',
        '| Linux 24.04 ![deprecated](badge) | x64 | `linux-24.04` |',
        '| Linux 200.04 Arm | arm64 | `linux-200.04-arm` |',
      ),
    },
    expect: 0,
    says: ['| runner label | linux-24.04 | linux-100.04 | n/a | n/a | listed, deprecated |'],
  },
  {
    name: 'a runner label the table does not list',
    replies: { [IMAGES]: images('| Other 1 | x64 | `other-1` |') },
    expect: 0,
    says: ['| runner label | linux-24.04 | - | n/a | n/a | not listed |', checked(PINS)],
  },
  {
    name: 'replies that cannot be read',
    replies: {
      [RUST]: 'manifest-version = "2"\n',
      [NODE]: '<html>a sign-in page</html>',
      [TYPOS]: '{"message":"no release here"}',
      [CYCLONEDX]: '[]',
      [IMAGES]: '# moved elsewhere\n',
    },
    expect: 0,
    says: [
      '| Rust | 1.2.3 | - | - | - | failed: the stable channel file has no rustc version or date |',
      '| Node | 8.1.0 | - | - | - | failed: nodejs.org did not send JSON |',
      '| TYPOS | 1.0.0 | - | - | - | failed: crate-ci/typos has no latest release with a date |',
      'failed: CycloneDX/cyclonedx-rust-cargo has no release tagged cargo-cyclonedx-* |',
      '| runner label | linux-24.04 | - | - | - | failed: the runner-images README lists no label |',
      checked(PINS - 5),
    ],
  },
  {
    name: 'hosts that refuse, stall or answer with an error',
    replies: { [RUST]: refused, [NODE]: timedOut, [TYPOS]: 403 },
    expect: 0,
    says: [
      'failed: static.rust-lang.org did not answer (ECONNREFUSED) |',
      'failed: nodejs.org did not answer (timed out) |',
      'failed: api.github.com/repos/crate-ci/typos/releases/latest answered 403 |',
      checked(PINS - 3),
    ],
  },
  {
    name: 'no host answers',
    replies: Object.fromEntries(Object.keys(REPLIES).map((url) => [url, refused])),
    expect: 1,
    says: [checked(0)],
  },
  {
    name: 'pin files that are missing or hold no pin',
    files: { 'rust-toolchain.toml': null, '.nvmrc': 'lts\n' },
    expect: 0,
    says: [
      '| Rust | - | - | - | - | failed: rust-toolchain.toml is missing |',
      '| Node | lts | - | - | - | failed: .nvmrc holds no version |',
      checked(PINS - 2),
    ],
  },
  {
    name: 'markup in a release tag',
    replies: { [TYPOS]: latest('v<b>1|2', '2026-01-12') },
    expect: 0,
    says: [String.raw`| TYPOS | 1.0.0 | <b>1\|2 |`],
    summary: [String.raw`| TYPOS | 1.0.0 | &lt;b&gt;1\|2 |`],
  },
];

interface Outcome {
  readonly out: string;
  readonly summary: string;
  readonly code: number;
  // The hosts that were sent the token.
  readonly trusted: ReadonlySet<string>;
}

const run = async (root: string, c: Case): Promise<Outcome> => {
  const files = Object.entries({ ...FILES, ...c.files });
  for (const [file, text] of files) {
    if (text === null) continue;
    mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    writeFileSync(path.join(root, file), text);
  }
  const replies = new Map(Object.entries({ ...REPLIES, ...c.replies }));
  const trusted = new Set<string>();
  const outcome = await report({
    root,
    today: TODAY,
    token: TOKEN,
    fetch: (url, init) => {
      if (new Headers(init.headers).get('Authorization') === `Bearer ${TOKEN}`)
        trusted.add(url.hostname);
      const reply = replies.get(url.href) ?? 404;
      if (reply instanceof Error) return Promise.reject(reply);
      return Promise.resolve(
        typeof reply === 'number' ? new Response('', { status: reply }) : new Response(reply),
      );
    },
  });
  return { ...outcome, trusted };
};

const problemsOf = (c: Case, outcome: Outcome): string[] => {
  const problems: string[] = [];
  if (outcome.code !== c.expect)
    problems.push(`exit ${String(outcome.code)}, expected ${String(c.expect)}`);
  for (const line of c.says)
    if (!outcome.out.includes(line)) problems.push(`no output holding "${line}"`);
  const summaryLines = c.summary ?? [];
  for (const line of summaryLines)
    if (!outcome.summary.includes(line)) problems.push(`no summary holding "${line}"`);
  const hosts = [...outcome.trusted].join(', ');
  if (hosts !== 'api.github.com') problems.push(`the token went to "${hosts}"`);
  return problems;
};

const dir = mkdtempSync(path.join(tmpdir(), 'freshness-selftest-'));
let failures: string[];
try {
  const found = await Promise.all(
    cases.map(async (c, index) => {
      const outcome = await run(path.join(dir, `case-${String(index)}`), c);
      const problems = problemsOf(c, outcome);
      return problems.length > 0 ? [`${c.name}: ${problems.join('; ')}`] : [];
    }),
  );
  failures = found.flat();
} finally {
  rmSync(dir, { recursive: true, force: true });
}
for (const failure of failures)
  process.stdout.write(`freshness self-test: not as expected: ${failure}\n`);
const expected = cases.length - failures.length;
process.stdout.write(
  `freshness self-test: cases ${String(cases.length)}, as expected ${String(expected)}\n`,
);
process.exitCode = cases.length > 0 && expected === cases.length ? 0 : 1;
