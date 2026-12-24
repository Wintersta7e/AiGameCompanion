// Self-test of the third-party notices: planted packages, notices files, SBOMs
// and a planted toolchain notices file, each with the outcome it must get. It
// reads no package and runs no command.
//
//   node crates/launcher/scripts/third-party-notices.selftest.ts
import {
  type Assembled,
  type Candidate,
  type LicenceFile,
  type Reviewed,
  assemble,
  choose,
  isLicenceFile,
  licencesIn,
  lockedRuntime,
  packageOf,
  problemsOf,
  programPackages,
  render,
  sbomParts,
  standardLibrary,
  styleImports,
} from './third-party-notices.ts';

const MIT = (holder: string): string =>
  `MIT License\n\nCopyright (c) 2020 ${holder}\n\nPermission is hereby granted, free of charge, to any person obtaining a copy.\n\nThe above copyright notice and this permission notice shall be included.\n`;
const APACHE =
  'Apache License\nVersion 2.0, January 2004\n\nTERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION\n';
const POINTER =
  'Copyright 2019 Planted.\nLicensed under the Apache License, Version 2.0, or MIT.\n';
const MPL = 'Mozilla Public License Version 2.0\n\n1.1. "Contributor"\n    means each one.\n';

const file = (name: string, text: string): LicenceFile => ({ name, text });
const crate = (
  name: string,
  licence: string,
  files: readonly LicenceFile[],
  group: Candidate['group'] = 'crate',
): Candidate => ({
  group,
  name,
  version: '1.0.0',
  licence,
  files,
  page: `https://crates.io/crates/${name}/1.0.0`,
  source: `https://static.crates.io/crates/${name}/${name}-1.0.0.crate`,
});
const reviewed = (key: string, text: string): Reviewed => ({
  crates: [key],
  file: 'planted.txt',
  from: 'https://example.com/LICENSE',
  text,
});
const allowed = (): ReadonlySet<string> => new Set(['MIT', 'Apache-2.0', 'MPL-2.0']);
const make = (candidates: readonly Candidate[], texts: readonly Reviewed[] = []): Assembled =>
  assemble(candidates, texts, allowed);

const ONE = crate('one', 'MIT', [file('LICENSE', MIT('One'))]);
const TWO = crate('two', 'MIT OR Apache-2.0', [
  file('LICENSE-APACHE', APACHE),
  file('LICENSE-MIT', MIT('Two')),
  file('src/foreign/LICENSE', APACHE),
]);
const PAGE = crate('page', 'MIT', [file('LICENSE', MIT('One').replaceAll('\n', '\r\n'))], 'npm');
const WEAK = crate('weak', 'MPL-2.0', [file('LICENSE', MPL)]);
// Pieces the cases below would otherwise nest too deep.
const OWN = file('LICENSE', MIT('X'));
const POINTING = crate('pointer', 'Apache-2.0', [file('COPYING', POINTER)]);
const ALL = make([PAGE, TWO, WEAK, ONE]).parts;
const NOTICES = render('1.2.3', ALL);

// The notices with one part's entry, or one text, taken out.
const without = (key: string): string =>
  NOTICES.replace(new RegExp(String.raw`\n${key}\n(?: {2}.*\n)+`, 'u'), () => '\n');

const sbom = (...components: readonly (readonly [string, string])[]): string =>
  JSON.stringify({
    components: components.map(([name, scope]) => ({ name, version: '1.0.0', scope })),
  });

const TOOLCHAIN = [
  '<h2 id="in-tree-files">In-tree files</h2>',
  '<p><b>License:</b> Apache-2.0 OR MIT</p>',
  '<p><b>Copyright:</b> The Planted Developers &#60;x&#62;</p>',
  '<h2 id="out-of-tree-dependencies">Out-of-tree dependencies</h2>',
  '<h3>P in-library-0.2.0</h3><p><b>License:</b> MIT</p>',
  `<summary><code>LICENSE</code></summary>\n<pre>\n${MIT('Library &#38; Co')}</pre>`,
  '<h3>P other-platform-0.1.0</h3><p><b>License:</b> MIT</p>',
].join('\n');
const library = (compiled: readonly string[], notices = TOOLCHAIN): string => {
  try {
    const found = standardLibrary(notices, '9.9.9', compiled, (id) =>
      id === 'Apache-2.0' ? APACHE : undefined,
    );
    return JSON.stringify([found.map((part) => part.name), make(found).failures, found]);
  } catch (error) {
    return String(error);
  }
};

const METADATA = {
  workspace_members: ['app'],
  packages: ['app', 'used', 'deep', 'tool'].map((id) => ({ id, name: id })),
  resolve: {
    nodes: [
      {
        id: 'app',
        deps: [
          { pkg: 'used', dep_kinds: [{ kind: null }] },
          { pkg: 'tool', dep_kinds: [{ kind: 'build' }, { kind: 'dev' }] },
        ],
      },
      { id: 'used', deps: [{ pkg: 'deep', dep_kinds: [{ kind: 'build' }, { kind: null }] }] },
    ],
  },
};

const chosen = (expression: string, ...held: readonly string[]): string =>
  JSON.stringify(
    choose(expression, (licence) => (held.includes(licence) ? undefined : `no ${licence}`)),
  );

// What was found, and what it must be: a text it equals, or a line it holds.
interface Case {
  readonly name: string;
  readonly found: string;
  readonly is?: string;
  readonly holds?: string;
}

const failuresOf = (candidates: readonly Candidate[], texts?: readonly Reviewed[]): string =>
  make(candidates, texts).failures.join('\n');
const namesOf = (assembled: Assembled): string =>
  assembled.parts.flatMap((part) => part.files.map((item) => item.name)).join(' ');
const problems = (notices: string, ...components: readonly string[]): string =>
  problemsOf(notices, '1.2.3', ALL, components).join('\n');

const cases: readonly Case[] = [
  { name: 'complete packages', found: failuresOf([ONE, TWO, WEAK, PAGE]), is: '' },
  {
    name: 'a crate without a text',
    found: failuresOf([ONE, crate('bare', 'MIT', [])]),
    holds: 'bare 1.0.0 (MIT): no MIT text; its package ships no licence file',
  },
  {
    name: 'a crate whose licence file is blank',
    found: failuresOf([crate('blank', 'MIT', [file('LICENSE', ' \n')])]),
    holds: 'blank 1.0.0 (MIT): no MIT text; its package ships no licence file',
  },
  {
    name: 'a crate whose file only points to a licence',
    found: failuresOf([crate('pointer', 'MIT OR Apache-2.0', [file('COPYING', POINTER)])]),
    holds: 'pointer 1.0.0 (MIT OR Apache-2.0): no MIT text, no Apache-2.0 text',
  },
  {
    name: 'a page package without a text',
    found: failuresOf([crate('bare', 'MIT', [], 'npm')], []),
    holds: 'bare 1.0.0 (MIT): no MIT text',
  },
  {
    name: 'a licence nobody allowed',
    found: failuresOf([crate('strict', 'GPL-3.0-only', [OWN])]),
    holds: 'GPL-3.0-only is not an allowed licence',
  },
  {
    name: 'a crate without a licence field',
    found: failuresOf([crate('silent', '', [OWN])]),
    holds: "silent 1.0.0 (): licence '' cannot be read",
  },
  {
    name: 'a reviewed text for a crate without one',
    found: failuresOf([crate('bare', 'MIT', [])], [reviewed('bare 1.0.0', MIT('Bare'))]),
    is: '',
  },
  {
    name: 'a reviewed text beside the file that points to it',
    found: namesOf(make([POINTING], [reviewed('pointer 1.0.0', APACHE)])),
    is: 'COPYING planted.txt',
  },
  {
    name: 'a reviewed text for another version',
    found: failuresOf([crate('bare', 'MIT', [])], [reviewed('bare 0.9.0', MIT('Bare'))]),
    holds: 'has a text for bare 0.9.0, which needs none or is not in the program',
  },
  {
    name: 'a reviewed text nothing needs',
    found: failuresOf([ONE], [reviewed('one 1.0.0', MIT('One'))]),
    holds: 'has a text for one 1.0.0, which needs none',
  },
  {
    name: 'the choice not taken is left out, foreign code stays',
    found: namesOf(make([TWO])),
    is: 'LICENSE-MIT src/foreign/LICENSE',
  },
  { name: 'the notices of this tree', found: problems(NOTICES, 'one 1.0.0', 'page 1.0.0'), is: '' },
  {
    name: 'the same bytes whatever the order',
    found: render('1.2.3', make([ONE, WEAK, PAGE, TWO]).parts),
    is: NOTICES,
  },
  {
    name: 'one text serves the parts that ship the same one',
    found: String(NOTICES.split(MIT('One').trim()).length - 1),
    is: '1',
  },
  {
    name: 'the source of a crate that asks for it',
    found: NOTICES,
    holds: '  Unchanged source: https://static.crates.io/crates/weak/weak-1.0.0.crate\n',
  },
  {
    name: 'a part taken out of the notices',
    found: problems(without('two 1.0.0')),
    is: 'two 1.0.0 is missing from the notices',
  },
  {
    name: 'a page package taken out of the notices',
    found: problems(without('page 1.0.0')),
    is: 'page 1.0.0 is missing from the notices',
  },
  {
    name: 'a copyright line taken out of the notices',
    found: problems(NOTICES.replace('Copyright (c) 2020 Two\n', '')),
    is: 'the text LICENSE-MIT of two 1.0.0 is missing from the notices',
  },
  {
    name: 'another word in the notices',
    found: problems(NOTICES.replace('A few', 'Some')),
    is: 'the notices differ from the ones this tree makes',
  },
  { name: 'empty notices', found: problems(''), holds: 'one 1.0.0 is missing from the notices' },
  {
    name: 'an SBOM component missing from the notices',
    found: problems(NOTICES, ...sbomParts(sbom(['one', 'required'], ['new', 'required']), 'x')),
    is: 'new 1.0.0 is in an SBOM and missing from the notices',
  },
  {
    name: 'a build tool in the SBOM',
    found: problems(NOTICES, ...sbomParts(sbom(['one', 'required'], ['tool', 'excluded']), 'x')),
    is: '',
  },
  {
    name: 'normal dependencies only',
    found: programPackages(METADATA)
      .map((item) => String(item['name']))
      .join(' '),
    is: 'used deep',
  },
  {
    name: 'the crates in the standard library',
    found: library(['std', 'core', 'in_library']),
    holds: '[["Rust standard library","in-library"],[],',
  },
  {
    name: "the toolchain's texts are decoded",
    found: library(['std', 'in_library']),
    holds: 'Copyright (c) 2020 Library & Co',
  },
  {
    name: 'a crate in the library that its notices do not name',
    found: library(['std', 'stranger']),
    holds: 'does not name stranger, a crate in the library',
  },
  {
    name: "a tag in the toolchain's notices that never ends",
    found: library(['std', 'in_library'], TOOLCHAIN.replace('Library &#38; Co', '<b Library')),
    holds: 'has a tag that never ends',
  },
  { name: 'first allowed choice', found: chosen('A OR B', 'B', 'A'), is: '{"used":["A"]}' },
  { name: 'only choice with a text', found: chosen('A/B', 'B'), is: '{"used":["B"]}' },
  { name: 'AND binds tighter', found: chosen('A OR B AND C', 'B', 'C'), is: '{"used":["B","C"]}' },
  { name: 'half of an AND', found: chosen('(A OR B) AND C', 'A'), is: '{"problem":"no C"}' },
  { name: 'an exception', found: chosen('A WITH E', 'A WITH E'), is: '{"used":["A WITH E"]}' },
  { name: 'an open bracket', found: chosen('(A OR B', 'A'), holds: 'cannot be read' },
  { name: 'two licences without a word', found: chosen('A B', 'A', 'B'), holds: 'cannot be read' },
  { name: 'a pointer is not a text', found: [...licencesIn(POINTER)].join(' '), is: '' },
  {
    name: 'a text in comment marks',
    found: [...licencesIn(MIT('X').replaceAll(/^/gmu, '// '))].join(' '),
    is: 'MIT',
  },
  {
    name: 'licence file names',
    found: ['LICENSE-MIT', 'a/LICENCE', 'COPYING', 'UNLICENSE', 'LICENSES/MIT.txt', 'NOTICES.md']
      .filter((name) => !isLicenceFile(name))
      .join(' '),
    is: '',
  },
  {
    name: 'other file names',
    found: ['src/license.rs', '.license_template', 'README.md', 'src/notice.c']
      .filter((name) => isLicenceFile(name))
      .join(' '),
    is: '',
  },
  {
    name: 'the package of a module',
    found: JSON.stringify(
      ['/x/node_modules/a/i.js', '/x/node_modules/a/node_modules/@b/c/i.js', '/x/src/a.ts'].map(
        (id) => packageOf(id),
      ),
    ),
    is: '["a","@b/c",null]',
  },
  {
    name: "a build tool's own code in the page",
    found: `${String(packageOf('\0vite/preload.js'))} ${String(packageOf('\0stranger/x.js'))}`,
    is: 'vite undefined',
  },
  {
    name: 'packages a stylesheet imports',
    found: styleImports(
      `@import 'plain';\n@import "@s/font/wght.css";\n@plugin 'extra/x';\n@import './own.css';\n@import url("https://example.com/x.css");`,
    ).join(' '),
    is: 'plain @s/font extra',
  },
  {
    name: 'runtime packages of the lock file',
    found: lockedRuntime({
      packages: { '': {}, 'node_modules/a': {}, 'node_modules/b': { dev: true } },
    }).join(' '),
    is: 'node_modules/a',
  },
];

const wrong = cases.filter(
  (c) =>
    (c.is !== undefined && c.found !== c.is) ||
    (c.holds !== undefined && !c.found.includes(c.holds)) ||
    (c.is === undefined && c.holds === undefined),
);
for (const c of wrong)
  process.stdout.write(
    `third-party notices self-test: not as expected: ${c.name}: ${c.found.slice(0, 300)}\n`,
  );
process.stdout.write(
  `third-party notices self-test: cases ${String(cases.length)}, as expected ${String(cases.length - wrong.length)}\n`,
);
process.exitCode = cases.length > 0 && wrong.length === 0 ? 0 : 1;
