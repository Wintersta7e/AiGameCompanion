// Makes and checks THIRD-PARTY-NOTICES.txt, the licence notices of every part
// of the program, which the release zip carries.
//
//   node crates/launcher/scripts/third-party-notices.ts make <repo-root> [<file>]
//   node crates/launcher/scripts/third-party-notices.ts check <repo-root> <file> <rust-sbom> <npm-sbom>
//
// The parts, each named with its version:
// - the crates of the Windows program (cargo metadata, normal dependencies).
//   Cargo resolves some features there that the build leaves out, so a few
//   listed crates are not in the program; none that is in it can be missing;
// - the npm packages the page is built from: every module a build of the page
//   loads (nothing is written), the packages its stylesheets import, and the
//   runtime dependencies in the lock file;
// - the Rust standard library of the pinned toolchain and the crates in it;
// - the libraries scripts/licence-texts/sources.json names, which a crate
//   links without shipping their licence.
// A text comes from the part's own package. A package without one needs an
// entry in sources.json for that exact version, naming where its text is from
// (whatever the package does ship stays); an entry nothing uses fails. A licence's standard wording never stands in
// for a missing text: it would lose the copyright line. That is why this is
// not cargo-about, which does so and only mentions it in its debug log.
// Where a licence is a choice, the first one that is allowed (deny.toml for
// crates, the dependency review's list for the rest) and has a text is taken.
// make without <file> only checks that the notices can be made. check fails on
// a part missing from <file>, on a component of either SBOM (build-only crates
// aside) missing from it, and on a file that differs from a fresh one.
// Exit status: 0 pass, 1 fail, 2 usage.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { configList, denyAllowed } from './licence-list.ts';

const TARGET = 'x86_64-pc-windows-msvc';
const LAUNCHER = 'crates/launcher';
const TEXTS = 'scripts/licence-texts';
const REGISTRY = 'registry+https://github.com/rust-lang/crates.io-index';
const RULE = '='.repeat(78);

export interface LicenceFile {
  readonly name: string;
  readonly text: string;
}

export interface Candidate {
  readonly group: Group;
  readonly name: string;
  readonly version: string;
  readonly licence: string;
  readonly files: readonly LicenceFile[];
  readonly page: string;
  // The unchanged source of this version, for the licences that ask for it.
  readonly source: string;
}

export interface Reviewed {
  readonly crates: readonly string[];
  readonly file: string;
  readonly from: string;
  readonly text: string;
}

interface Part extends Candidate {
  readonly used: readonly string[];
  readonly from: string | undefined;
}

export interface Assembled {
  readonly parts: readonly Part[];
  readonly failures: readonly string[];
}

const GROUPS = ['crate', 'npm', 'std', 'library'] as const;
type Group = (typeof GROUPS)[number];
const GROUP_TITLES: Readonly<Record<Group, string>> = {
  crate: 'Rust crates',
  npm: 'npm packages in the page',
  std: 'Rust standard library',
  library: 'Other libraries',
};

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);
const records = (value: unknown): Record<string, unknown>[] =>
  Array.isArray(value) ? value.filter((item) => isRecord(item)) : [];
const field = (record: Record<string, unknown>, key: string): string => {
  const value = record[key];
  return typeof value === 'string' ? value : '';
};
const strings = (value: unknown): string[] =>
  Array.isArray(value) ? value.filter((item) => typeof item === 'string') : [];
const parseRecord = (json: string, label: string): Record<string, unknown> => {
  const value: unknown = JSON.parse(json);
  if (!isRecord(value)) throw new Error(`${label} is not a JSON object`);
  return value;
};

const keyOf = (part: { readonly name: string; readonly version: string }): string =>
  `${part.name} ${part.version}`;
const byText = (a: string, b: string): number => (a < b ? -1 : Number(a > b));

// ---------------------------------------------------------------------------
// Licence texts

// The same text is written once, whatever its line endings.
export const tidy = (text: string): string =>
  text
    .replace(/^\u{FEFF}/u, '')
    .replaceAll(/\r\n?/gu, '\n')
    .split('\n')
    .map((line) => line.trimEnd())
    .join('\n')
    .replace(/^\n+/u, '')
    .trimEnd();

// Phrases only the full text of a licence holds: a pointer to a licence, or
// the short header Apache-2.0 asks for in each file, is not its text.
const MARKS: readonly (readonly [string, readonly RegExp[]])[] = [
  [
    'MIT',
    [
      /permission is hereby granted, free of charge, to any person obtaining/u,
      /copyright notice and this permission notice/u,
    ],
  ],
  [
    'Apache-2.0',
    [
      /apache license,? version 2\.0, january 2004/u,
      /terms and conditions for use, reproduction, and distribution/u,
    ],
  ],
  ['LLVM-exception', [/llvm exceptions to the apache 2\.0 license/u]],
  [
    'BSD-3-Clause',
    [/redistribution and use in source and binary forms/u, /used to endorse or promote products/u],
  ],
  ['BSD-2-Clause', [/redistribution and use in source and binary forms/u]],
  [
    'ISC',
    [
      /permission to use, copy, modify, and(?:\/or)? distribute this software for any purpose with or without fee is hereby granted, provided that/u,
    ],
  ],
  ['MPL-2.0', [/mozilla public license,? version 2\.0/u, /1\.1\. "?contributor"?/u]],
  ['Zlib', [/altered source versions must be plainly marked/u]],
  ['Unicode-3.0', [/unicode license v3/u, /permission is hereby granted, free of charge/u]],
  ['CC0-1.0', [/cc0 1\.0 universal/u, /statement of purpose/u]],
  ['OFL-1.1', [/sil open font license version 1\.1/u, /permission & conditions/u]],
];

export const licencesIn = (text: string): ReadonlySet<string> => {
  const flat = text
    .toLowerCase()
    .replaceAll(/^\s*\/{2,}/gmu, ' ')
    .replaceAll(/[\u{201C}\u{201D}]/gu, '"')
    .replaceAll(/[\s*#>]+/gu, ' ');
  return new Set(
    MARKS.filter(([, marks]) => marks.every((mark) => mark.test(flat))).map(([id]) => id),
  );
};

// ---------------------------------------------------------------------------
// Licence expressions

type Choice = { readonly used: readonly string[] } | { readonly problem: string };

// Reads an SPDX expression (crates also write `/` for OR) and takes, of each
// choice, the first branch `leaf` accepts.
export const choose = (
  expression: string,
  leaf: (licence: string) => string | undefined,
): Choice => {
  const tokens = expression.match(/[()/]|[^\s()/]+/gu) ?? [];
  const unreadable = { problem: `licence '${expression}' cannot be read` };
  let at = 0;
  const one = (): Choice => {
    const token = tokens[at];
    at += 1;
    if (token === '(') {
      const inner = either();
      at += 1;
      return tokens[at - 1] === ')' ? inner : unreadable;
    }
    if (token === undefined || /^(?:[)/]|OR|AND|WITH)$/u.test(token)) return unreadable;
    const exception = tokens[at] === 'WITH' ? ` WITH ${tokens[at + 1] ?? ''}` : '';
    if (exception !== '') at += 2;
    const licence = `${token}${exception}`;
    const problem = leaf(licence);
    return problem === undefined ? { used: [licence] } : { problem };
  };
  const all = (): Choice => {
    const terms = [one()];
    while (tokens[at] === 'AND') {
      at += 1;
      terms.push(one());
    }
    const used = terms.flatMap((term) => ('used' in term ? term.used : []));
    return terms.find((term) => 'problem' in term) ?? { used: [...new Set(used)] };
  };
  const either = (): Choice => {
    const branches = [all()];
    while (tokens[at] === 'OR' || tokens[at] === '/') {
      at += 1;
      branches.push(all());
    }
    const problems = branches.map((branch) => ('problem' in branch ? branch.problem : ''));
    const taken = branches.find((branch) => 'used' in branch);
    return taken ?? { problem: [...new Set(problems)].join(', ') };
  };
  const result = either();
  return at < tokens.length ? unreadable : result;
};

const idsOf = (licence: string): string[] => licence.split(' WITH ');

// A file that only holds the choice not taken is left out. One in a deeper
// folder belongs to foreign code inside the package and always stays.
const wanted = (file: LicenceFile, used: readonly string[]): boolean => {
  const held = licencesIn(file.text);
  const taken = new Set(used.flatMap((licence) => idsOf(licence)));
  return (
    held.size === 0 || /^(?!licen[cs]es?\/).*\//iu.test(file.name) || !held.isDisjointFrom(taken)
  );
};

export const assemble = (
  candidates: readonly Candidate[],
  reviewed: readonly Reviewed[],
  allowed: (group: Group) => ReadonlySet<string>,
): Assembled => {
  const parts: Part[] = [];
  const failures: string[] = [];
  const unused = new Set(reviewed.flatMap((entry) => entry.crates));
  for (const candidate of candidates) {
    const key = keyOf(candidate);
    const own = candidate.files.filter((file) => file.text.trim() !== '');
    const choiceFrom = (files: readonly LicenceFile[]): Choice => {
      const held = new Set(files.flatMap((file) => [...licencesIn(file.text)]));
      return choose(candidate.licence, (licence) => {
        if (!allowed(candidate.group).has(licence)) return `${licence} is not an allowed licence`;
        return idsOf(licence).every((id) => held.has(id)) ? undefined : `no ${licence} text`;
      });
    };
    let files = own;
    let choice = choiceFrom(own);
    let from: string | undefined;
    const entry =
      candidate.group === 'crate' ? reviewed.find((item) => item.crates.includes(key)) : undefined;
    if (entry !== undefined && 'problem' in choice) {
      unused.delete(key);
      files = [...own, { name: entry.file, text: entry.text }];
      choice = choiceFrom(files);
      ({ from } = entry);
    }
    if ('problem' in choice) {
      const where = own.length === 0 ? 'ships no licence file' : 'licence files do not do';
      failures.push(
        `${key} (${candidate.licence}): ${choice.problem}; its package ${where}, see ${TEXTS}/sources.json`,
      );
      continue;
    }
    const { used } = choice;
    parts.push({ ...candidate, files: files.filter((file) => wanted(file, used)), used, from });
  }
  failures.push(
    ...[...unused].map(
      (key) =>
        `${TEXTS}/sources.json has a text for ${key}, which needs none or is not in the program`,
    ),
  );
  const order = (part: Part): string => `${String(GROUPS.indexOf(part.group))} ${keyOf(part)}`;
  return { parts: parts.toSorted((a, b) => byText(order(a), order(b))), failures };
};

// ---------------------------------------------------------------------------
// The notices file

const textHeading = (n: number): string => `${RULE}\nText ${String(n)}`;

export const render = (version: string, parts: readonly Part[]): string => {
  const numbers = new Map<string, { n: number; names: Set<string>; users: string[] }>();
  const list = GROUPS.flatMap((group) => {
    const members = parts.filter((part) => part.group === group);
    if (members.length === 0) return [];
    const title = `${GROUP_TITLES[group]} (${String(members.length)})`;
    const entries = members.flatMap((part) => {
      const own = new Set<number>();
      for (const file of part.files) {
        const text = tidy(file.text);
        const known = numbers.get(text) ?? { n: numbers.size + 1, names: new Set(), users: [] };
        numbers.set(text, known);
        known.names.add(path.posix.basename(file.name));
        if (!own.has(known.n)) known.users.push(keyOf(part));
        own.add(known.n);
      }
      const used = part.used.join(' and ');
      return [
        '',
        keyOf(part),
        `  Licence: ${part.licence}${used === part.licence ? '' : ` -- used under ${used}`}`,
        `  Page: ${part.page}`,
        ...(part.used.includes('MPL-2.0') ? [`  Unchanged source: ${part.source}`] : []),
        ...(part.from === undefined ? [] : [`  Licence text taken from: ${part.from}`]),
        `  Texts: ${[...own].join(', ')}`,
      ];
    });
    return ['', RULE, title, RULE, ...entries];
  });
  const texts = numbers
    .entries()
    .flatMap(([text, { n, names, users }]) => [
      '',
      textHeading(n),
      `${[...names].join(', ')} -- ${users.join(', ')}`,
      RULE,
      '',
      text,
    ])
    .toArray();
  return `${[
    `Third-party notices for AI Game Companion ${version}`,
    '',
    'The program is built from the parts listed here, each with its version, its',
    'licence and the numbers of its licence texts, which follow the list. A few',
    'listed parts are only considered by the build and are not in the program.',
    "The program's own licence is in LICENSE.txt.",
    ...list,
    ...texts,
  ].join('\n')}\n`;
};

// Each listed part and each text of a notices file.
const readNotices = (notices: string): { parts: ReadonlySet<string>; texts: string } => {
  const start = notices.indexOf(`\n${textHeading(1)}\n`);
  const list = start === -1 ? notices : notices.slice(0, start);
  return {
    parts: new Set(list.matchAll(/^(\S.*)\n {2}Licence: \S/gmu).map((found) => found[1] ?? '')),
    texts: start === -1 ? '' : notices.slice(start),
  };
};

// The components of a CycloneDX SBOM that are more than build tools.
export const sbomParts = (json: string, label: string): string[] => {
  const components = records(parseRecord(json, label)['components']);
  if (components.length === 0) throw new Error(`${label} lists no component`);
  return components
    .filter((component) => field(component, 'scope') !== 'excluded')
    .map((component) => `${field(component, 'name')} ${field(component, 'version')}`);
};

export const problemsOf = (
  notices: string,
  version: string,
  parts: readonly Part[],
  components: readonly string[],
): string[] => {
  const found = readNotices(notices);
  const problems = [
    ...parts.flatMap((part) => {
      const key = keyOf(part);
      if (!found.parts.has(key)) return `${key} is missing from the notices`;
      const lost = part.files.filter((file) => !found.texts.includes(`\n${tidy(file.text)}\n`));
      return lost.map((file) => `the text ${file.name} of ${key} is missing from the notices`);
    }),
    ...components
      .filter((key) => !found.parts.has(key))
      .map((key) => `${key} is in an SBOM and missing from the notices`),
  ];
  if (problems.length === 0 && notices !== render(version, parts))
    problems.push('the notices differ from the ones this tree makes');
  return [...new Set(problems)];
};

// ---------------------------------------------------------------------------
// Where the parts come from

const LICENCE_NAME =
  /^(?:un)?licen[cs]e|[-_.]licen[cs]e|^copying|^copyright|^notice|^patents|third[-_ ]?party/iu;
const IN_LICENCE_DIR = /(?:^|\/)licen[cs]es\//iu;
const CODE_NAME =
  /^\.|\.(?:[chd]|cc|cpp|css|go|hbs|html|js|json|mjs|png|py|rs|sh|svg|toml|ts|ya?ml)$/iu;

export const isLicenceFile = (file: string): boolean => {
  const name = path.posix.basename(file);
  return !CODE_NAME.test(name) && (LICENCE_NAME.test(name) || IN_LICENCE_DIR.test(file));
};

// Old licence files are not all UTF-8.
const readText = (file: string): string => {
  const bytes = readFileSync(file);
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return new TextDecoder('windows-1252').decode(bytes);
  }
};

const licenceFiles = (dir: string): LicenceFile[] => {
  const walk = (below: string): string[] =>
    readdirSync(path.join(dir, below), { withFileTypes: true }).flatMap((entry) => {
      const file = path.posix.join(below, entry.name);
      if (entry.isDirectory()) return entry.name === 'node_modules' ? [] : walk(file);
      return entry.isFile() && isLicenceFile(file) ? file : [];
    });
  return walk('')
    .toSorted(byText)
    .map((name) => ({ name, text: readText(path.join(dir, name)) }));
};

// The packages the root depends on through normal dependencies.
export const programPackages = (metadata: Record<string, unknown>): Record<string, unknown>[] => {
  const packages = new Map(records(metadata['packages']).map((item) => [field(item, 'id'), item]));
  const resolve = isRecord(metadata['resolve']) ? metadata['resolve'] : {};
  const nodes = new Map(records(resolve['nodes']).map((node) => [field(node, 'id'), node]));
  const [root = ''] = strings(metadata['workspace_members']);
  const needs = (id: string): string[] =>
    records(nodes.get(id)?.['deps'])
      .filter((dep) => records(dep['dep_kinds']).some((kind) => kind['kind'] === null))
      .map((dep) => field(dep, 'pkg'));
  const seen = new Set<string>();
  let next = new Set(needs(root));
  while (next.size > 0) {
    for (const id of next) seen.add(id);
    next = new Set([...next].flatMap((id) => needs(id))).difference(seen);
  }
  return [...seen].map((id) => {
    const found = packages.get(id);
    if (found === undefined) throw new Error(`cargo metadata does not describe ${id}`);
    return found;
  });
};

const run = (root: string, command: string, args: readonly string[]): string =>
  execFileSync(command, args, { cwd: root, encoding: 'utf8', maxBuffer: 2 ** 28 });

interface Crates {
  readonly version: string;
  readonly candidates: readonly Candidate[];
  readonly dirs: ReadonlyMap<string, string>;
}

const crates = (root: string): Crates => {
  const manifest = `${LAUNCHER}/src-tauri/Cargo.toml`;
  const args = [
    'metadata',
    '--locked',
    '--format-version=1',
    `--filter-platform=${TARGET}`,
    `--manifest-path=${manifest}`,
    '--features=custom-protocol',
  ];
  const metadata = parseRecord(run(root, 'cargo', args), 'cargo metadata');
  const [launcher] = strings(metadata['workspace_members']);
  const own = records(metadata['packages']).find((item) => item['id'] === launcher) ?? {};
  const dirs = new Map<string, string>();
  const candidates = programPackages(metadata).map((item): Candidate => {
    const [name, version] = [field(item, 'name'), field(item, 'version')];
    if (field(item, 'source') !== REGISTRY) throw new Error(`${name} is not from crates.io`);
    const dir = path.dirname(field(item, 'manifest_path'));
    dirs.set(`${name} ${version}`, dir);
    return {
      group: 'crate',
      name,
      version,
      licence: field(item, 'license'),
      files: licenceFiles(dir),
      page: `https://crates.io/crates/${name}/${version}`,
      source: `https://static.crates.io/crates/${name}/${name}-${version}.crate`,
    };
  });
  return { version: field(own, 'version'), candidates, dirs };
};

// The package a module of the page belongs to: null for the page's own code,
// undefined when nobody can tell. A build tool's own code has a virtual name.
export const packageOf = (id: string): string | null | undefined => {
  if (id.startsWith('\0')) return /^\0(vite|rolldown)\//u.exec(id)?.[1];
  const below = id.replaceAll('\\', '/').split('node_modules/');
  return below.length === 1 ? null : /^(?:@[^/]+\/)?[^/]+/u.exec(below.at(-1) ?? '')?.[0];
};

// The packages a stylesheet or a component's style imports by name. The build
// reports a stylesheet as one module, whatever it was put together from.
export const styleImports = (source: string): string[] =>
  source
    .matchAll(/@(?:import|plugin|reference|config)\s+(?:url\(\s*)?["']([^"'./][^"':]*)["']/gu)
    .map((found) => packageOf(`node_modules/${found[1] ?? ''}`))
    .filter((name) => typeof name === 'string')
    .toArray();

// The lock file's packages that are not only development tools.
export const lockedRuntime = (lock: Record<string, unknown>): string[] =>
  Object.entries(isRecord(lock['packages']) ? lock['packages'] : {})
    .filter(([key, entry]) => key !== '' && isRecord(entry) && entry['dev'] !== true)
    .map(([key]) => key);

const pageModules = async (dir: string): Promise<string[]> => {
  const { build } = await import('vite');
  // Every module the build reads, those whose code it then drops included.
  const modules: string[] = [];
  await build({
    root: dir,
    logLevel: 'error',
    build: { write: false },
    plugins: [
      {
        name: 'page-modules',
        moduleParsed(module) {
          modules.push(module.id);
        },
        generateBundle(_options, bundle) {
          for (const output of Object.values(bundle)) {
            modules.push(
              ...(output.type === 'asset' ? output.originalFileNames : output.moduleIds),
            );
          }
        },
      },
    ],
  });
  return modules;
};

// The package folders a module of the page brings in.
const foldersOf = (dir: string, id: string): string[] => {
  const name = packageOf(id);
  if (name === undefined) throw new Error(`the page holds ${id}, whose package is not known`);
  if (name === null) {
    const file = path.resolve(dir, id.replace(/\?.*$/u, ''));
    if (!existsSync(file)) throw new Error(`the page holds ${id}, which is no file`);
    const styles = /\.(?:css|svelte)$/u.test(file) ? styleImports(readFileSync(file, 'utf8')) : [];
    return styles.map((style) => `node_modules/${style}`);
  }
  // A copy inside another package's folder is a package of its own.
  const file = id.replaceAll('\\', '/');
  const from = file.indexOf('node_modules/');
  const outer = from === -1 ? '' : file.slice(from, file.lastIndexOf('node_modules/'));
  return [`${outer}node_modules/${name}`];
};

const npmPackages = async (root: string): Promise<Candidate[]> => {
  const dir = path.join(root, LAUNCHER);
  const lock = readFileSync(path.join(dir, 'package-lock.json'), 'utf8');
  const modules = await pageModules(dir);
  const folders = new Set([
    ...lockedRuntime(parseRecord(lock, 'package-lock.json')),
    ...modules.flatMap((id) => foldersOf(dir, id)),
  ]);
  const found = [...folders].map((folder): Candidate => {
    const at = path.join(dir, folder);
    const manifest = parseRecord(readFileSync(path.join(at, 'package.json'), 'utf8'), folder);
    const [name, version] = [field(manifest, 'name'), field(manifest, 'version')];
    return {
      group: 'npm',
      name,
      version,
      licence: field(manifest, 'license'),
      files: licenceFiles(at),
      page: `https://www.npmjs.com/package/${name}/v/${version}`,
      source: `https://registry.npmjs.org/${name}/-/${path.posix.basename(name)}-${version}.tgz`,
    };
  });
  const byKey = new Map(found.map((part) => [keyOf(part), part]));
  return byKey.values().toArray();
};

const ENTITIES: Readonly<Record<string, string>> = { amp: '&', lt: '<', gt: '>', quot: '"' };
const withoutTags = (html: string): string => {
  const [text = '', ...tags] = html.split('<');
  const after = tags.map((tag) => {
    const end = tag.indexOf('>');
    if (end === -1) throw new Error("the toolchain's notices file has a tag that never ends");
    return tag.slice(end + 1);
  });
  return [text, ...after].join('');
};
const plain = (html: string): string =>
  withoutTags(html).replaceAll(/&(?:#(\d+)|#x([\da-f]+)|(\w+));/giu, (whole, dec, hex, name) => {
    if (typeof dec === 'string') return String.fromCodePoint(Number(dec));
    if (typeof hex === 'string') return String.fromCodePoint(Number.parseInt(hex, 16));
    return ENTITIES[String(name)] ?? whole;
  });

// The library's own crates; the toolchain's notices cover them as one part.
const STD_OWN =
  /^(?:alloc|compiler_builtins|core|panic_abort|panic_unwind|proc_macro|profiler_builtins|rustc_std_workspace_\w+|std|std_detect|sysroot|test|unwind)$/u;

// The standard library and the crates compiled into it, from the notices file
// the toolchain ships. That file covers every platform and the library's own
// tests, so `compiled` (the crate names in the Windows target's folder) picks.
export const standardLibrary = (
  html: string,
  version: string,
  compiled: readonly string[],
  licenceText: (id: string) => string | undefined,
): Candidate[] => {
  const [head = '', ...blocks] = html.split('<h3>');
  const page = `https://github.com/rust-lang/rust/tree/${version}`;
  const source = `https://static.rust-lang.org/dist/rustc-${version}-src.tar.xz`;
  const inTree = plain(
    /<h2 id="in-tree-files">([\s\S]*?)<h2 id="out-of-tree-dependencies">/u.exec(head)?.[1] ?? '',
  );
  const licences = [
    ...new Set(inTree.matchAll(/License:\s*(\S.*)/gu).map((found) => (found[1] ?? '').trim())),
  ];
  if (licences.length === 0) throw new Error("the toolchain's notices file cannot be read");
  // Its MIT text is a template without a copyright line: Apache-2.0 is taken.
  const ids = new Set(licences.flatMap((item) => item.match(/[\w.-]+/gu) ?? []));
  for (const word of ['MIT', 'AND', 'OR', 'WITH']) ids.delete(word);
  const texts = [...ids].flatMap((id) => {
    const text = licenceText(id);
    return text === undefined ? [] : { name: `${id}.txt`, text };
  });
  const own: Candidate = {
    group: 'std',
    name: 'Rust standard library',
    version,
    licence: licences.map((item) => (licences.length > 1 ? `(${item})` : item)).join(' AND '),
    files: [
      {
        name: 'COPYRIGHT-library',
        text: inTree.replaceAll(/\n\s*\n/gu, '\n').replaceAll(/^\s+/gmu, ''),
      },
      ...texts,
    ],
    page,
    source,
  };
  const listed = blocks.map((block): Candidate => {
    const [, name = '', number = ''] = /^\S+ (.+?)-(\d+\.\d+\.\d[^<]*)</u.exec(block) ?? [];
    const files = block
      .matchAll(/<summary><code>([^<]*)<\/code><\/summary>\s*<pre>([\s\S]*?)<\/pre>/gu)
      .map((found) => ({ name: plain(found[1] ?? ''), text: plain(found[2] ?? '') }))
      .toArray();
    return {
      group: 'std',
      name,
      version: number,
      licence: plain(/<b>License:<\/b>([^<]*)</u.exec(block)?.[1] ?? '').trim(),
      files,
      page: `https://crates.io/crates/${name}/${number}`,
      source: `https://static.crates.io/crates/${name}/${name}-${number}.crate`,
    };
  });
  const foreign = [...new Set(compiled)].filter((name) => !STD_OWN.test(name));
  return [
    own,
    ...foreign.flatMap((name) => {
      const found = listed.filter((part) => part.name.replaceAll('-', '_') === name);
      if (found.length === 0)
        throw new Error(
          `the toolchain's notices file does not name ${name}, a crate in the library`,
        );
      return found;
    }),
  ];
};

const toolchain = (root: string): Candidate[] => {
  const sysroot = run(root, 'rustc', ['--print', 'sysroot']).trim();
  const version = /^rustc (\S+)/u.exec(run(root, 'rustc', ['--version']))?.[1] ?? '';
  const doc = path.join(sysroot, 'share/doc/rust');
  const compiled = readdirSync(path.join(sysroot, 'lib/rustlib', TARGET, 'lib'))
    .map((file) => /^lib(\w+)-[\da-f]+\.rlib$/u.exec(file)?.[1])
    .filter((name) => name !== undefined);
  if (!compiled.includes('std')) throw new Error(`the toolchain has no ${TARGET} library`);
  return standardLibrary(
    readFileSync(path.join(doc, 'COPYRIGHT-library.html'), 'utf8'),
    version,
    compiled,
    (id) => {
      const file = path.join(doc, 'licenses', `${id}.txt`);
      return existsSync(file) ? readText(file) : undefined;
    },
  );
};

const libraries = (
  entries: readonly Record<string, unknown>[],
  dirs: ReadonlyMap<string, string>,
  textOf: (file: string) => string,
): Candidate[] =>
  entries.map((entry) => {
    const [name, crate] = [field(entry, 'name'), field(entry, 'crate')];
    const dir = dirs.get(crate);
    if (dir === undefined)
      throw new Error(
        `${TEXTS}/sources.json: ${name} belongs to ${crate}, which is not in the program`,
      );
    const bytes = readFileSync(path.join(dir, field(entry, 'library')));
    if (createHash('sha256').update(bytes).digest('hex') !== field(entry, 'sha256'))
      throw new Error(
        `${TEXTS}/sources.json: ${field(entry, 'library')} of ${crate} is another file`,
      );
    return {
      group: 'library',
      name,
      version: field(entry, 'version'),
      licence: field(entry, 'licence'),
      files: strings(entry['files']).map((file) => ({ name: file, text: textOf(file) })),
      page: field(entry, 'from'),
      source: field(entry, 'from'),
    };
  });

const collect = async (root: string): Promise<Assembled & { readonly version: string }> => {
  const read = (file: string): string => readFileSync(path.join(root, file), 'utf8');
  const textOf = (file: string): string => readText(path.join(root, TEXTS, file));
  const sources = parseRecord(read(`${TEXTS}/sources.json`), `${TEXTS}/sources.json`);
  const reviewed = records(sources['crates']).map((entry): Reviewed => {
    const file = field(entry, 'file');
    return {
      crates: strings(entry['crates']),
      file,
      from: field(entry, 'from'),
      text: textOf(file),
    };
  });
  const rust = crates(root);
  const candidates = [
    ...rust.candidates,
    ...(await npmPackages(root)),
    ...toolchain(root),
    ...libraries(records(sources['libraries']), rust.dirs, textOf),
  ];
  const deny = new Set(denyAllowed(read('deny.toml')));
  const rest = new Set(configList(read('.github/dependency-review-config.yml'), 'allow-licenses'));
  const assembled = assemble(candidates, reviewed, (group) => (group === 'crate' ? deny : rest));
  return { version: rust.version, ...assembled };
};

const main = async (mode: string, given: string, files: readonly string[]): Promise<number> => {
  const root = path.resolve(given);
  const { version, parts, failures } = await collect(root);
  const problems = [...failures];
  const notices = render(version, parts);
  for (const place of [root, os.homedir()]) {
    if (notices.includes(place)) problems.push('the notices hold a path of this machine');
  }
  const [file, ...sboms] = files;
  if (mode === 'check') {
    const components = sboms.flatMap((sbom) =>
      sbomParts(readFileSync(sbom, 'utf8'), path.basename(sbom)),
    );
    problems.push(...problemsOf(readFileSync(file ?? '', 'utf8'), version, parts, components));
  } else if (file !== undefined && problems.length === 0) {
    writeFileSync(file, notices);
  }
  const counts = GROUPS.map(
    (group) => `${group} ${String(parts.filter((part) => part.group === group).length)}`,
  ).join(' ');
  const texts = notices.matchAll(/^Text \d+$/gmu).toArray().length;
  const lines = [
    `third-party notices: ${counts} texts ${String(texts)} bytes ${String(Buffer.byteLength(notices))}`,
    ...problems.map((problem) => `third-party notices: FAIL ${problem}`),
  ];
  process.stdout.write(`${lines.join('\n')}\n`);
  return problems.length === 0 ? 0 : 1;
};

if (import.meta.filename === path.resolve(process.argv[1] ?? '')) {
  const [mode, root, ...files] = process.argv.slice(2);
  const fits = mode === 'make' ? files.length <= 1 : mode === 'check' && files.length === 3;
  if (mode === undefined || root === undefined || !fits) {
    process.stderr.write(
      'usage: third-party-notices.ts make <repo-root> [<file>] | check <repo-root> <file> <rust-sbom> <npm-sbom>\n',
    );
    process.exitCode = 2;
  } else {
    process.exitCode = await main(mode, root, files);
  }
}
