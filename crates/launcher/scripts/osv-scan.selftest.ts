// Self-test of the osv-scanner checker: literal osv reports against ignore
// files planted in a throwaway directory and a planted cargo-deny crate list,
// each with the verdict it must get.
//
//   node crates/launcher/scripts/osv-scan.selftest.ts
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { builtCrates, check } from './osv-scan.ts';

interface Vuln {
  readonly id: string;
  readonly aliases?: readonly string[];
}

interface Pkg {
  readonly name: string;
  readonly vulns?: readonly Vuln[];
}

interface Case {
  readonly name: string;
  readonly report: string;
  readonly expect: number;
  // The lines the checker must print.
  readonly says: string | readonly string[];
  // The crate list; by default every planted crate but unbuilt-crate.
  readonly built?: ReadonlySet<string> | string;
}

const RUST_ID = 'RUSTSEC-2024-0429';
const RUST_ALIAS = 'GHSA-wrw7-89jp-8q8g';
// Listed under [bans], so the [advisories] ignore list does not own it.
const OTHER_TABLE_ID = 'RUSTSEC-2026-0003';
const NPM_ID = 'GHSA-gcqx-w48m-w2h4';

const root = mkdtempSync(path.join(tmpdir(), 'osv-scan-selftest-'));
mkdirSync(path.join(root, 'crates', 'launcher'), { recursive: true });
writeFileSync(
  path.join(root, 'deny.toml'),
  [
    '[graph]',
    'targets = []',
    '',
    '[advisories]',
    // A long run of blank lines: the table must be read past it in linear time.
    '\n'.repeat(500_000),
    'version = 2',
    'ignore = [',
    `    { id = "${RUST_ID}", reason = "planted" },`,
    ']',
    '',
    '[licenses]',
    'allow = ["MIT"]',
    '',
    '[bans]',
    'ignore = [',
    `    { id = "${OTHER_TABLE_ID}", reason = "planted" },`,
    ']',
    '',
  ].join('\n'),
);
writeFileSync(
  path.join(root, 'crates', 'launcher', 'npm-audit-ignore.json'),
  JSON.stringify([{ id: NPM_ID, package: 'merge-package', reason: 'planted' }]),
);

const BUILT_NAMES = ['clean-crate', 'unsound-crate', 'merge-package', 'certs', 'advised-crate'];
const BUILT_LIST = Object.fromEntries(
  BUILT_NAMES.map((name) => [`${name} 1.0.0 registry+planted`, { licenses: ['MIT'] }]),
);
const BUILT = builtCrates(JSON.stringify(BUILT_LIST));
const UNBUILT_ID = 'RUSTSEC-2026-0002';

const CARGO = path.join(root, 'Cargo.lock');
const NPM = path.join(root, 'crates', 'launcher', 'package-lock.json');

const result = (file: string, packages: readonly Pkg[]): Record<string, unknown> => ({
  source: { path: file, type: 'lockfile' },
  packages: packages.map((pkg) => ({
    package: { name: pkg.name, version: '1.0.0', ecosystem: 'planted' },
    ...(pkg.vulns !== undefined && {
      vulnerabilities: pkg.vulns.map((v) => ({ id: v.id, aliases: v.aliases ?? [] })),
    }),
  })),
});

// Both lockfiles, each with one clean package beside the planted ones.
const report = (cargo: readonly Pkg[], npm: readonly Pkg[]): string =>
  JSON.stringify({
    results: [
      result(CARGO, [{ name: 'clean-crate' }, ...cargo]),
      result(NPM, [{ name: 'clean-package' }, ...npm]),
    ],
  });

const cases: readonly Case[] = [
  {
    name: 'an id that only another deny.toml table lists',
    report: report([{ name: 'certs', vulns: [{ id: OTHER_TABLE_ID }] }], []),
    expect: 1,
    says: `FAIL Cargo.lock certs 1.0.0 ${OTHER_TABLE_ID}`,
  },
  {
    name: 'deny.toml id',
    report: report([{ name: 'unsound-crate', vulns: [{ id: RUST_ID }] }], []),
    expect: 0,
    says: 'findings 1 accepted 1 failing 0',
  },
  {
    name: 'deny.toml id as an alias',
    report: report(
      [{ name: 'unsound-crate', vulns: [{ id: RUST_ALIAS, aliases: [RUST_ID] }] }],
      [],
    ),
    expect: 0,
    says: 'findings 1 accepted 1 failing 0',
  },
  {
    name: 'npm id and package',
    report: report([], [{ name: 'merge-package', vulns: [{ id: NPM_ID }] }]),
    expect: 0,
    says: 'findings 1 accepted 1 failing 0',
  },
  {
    name: 'npm id on another package',
    report: report([], [{ name: 'other', vulns: [{ id: NPM_ID }] }]),
    expect: 1,
    says: `FAIL crates/launcher/package-lock.json other 1.0.0 ${NPM_ID}`,
  },
  {
    name: 'deny.toml id from package-lock.json',
    report: report([], [{ name: 'unsound-crate', vulns: [{ id: RUST_ID }] }]),
    expect: 1,
    says: `FAIL crates/launcher/package-lock.json unsound-crate 1.0.0 ${RUST_ID}`,
  },
  {
    name: 'npm id and package from Cargo.lock',
    report: report([{ name: 'merge-package', vulns: [{ id: NPM_ID }] }], []),
    expect: 1,
    says: `FAIL Cargo.lock merge-package 1.0.0 ${NPM_ID}`,
  },
  {
    name: 'unowned',
    report: report(
      [{ name: 'certs', vulns: [{ id: 'RUSTSEC-2026-0001', aliases: ['CVE-1'] }] }],
      [],
    ),
    expect: 1,
    says: 'FAIL Cargo.lock certs 1.0.0 RUSTSEC-2026-0001 CVE-1',
  },
  {
    name: 'zero packages',
    report: JSON.stringify({ results: [result(CARGO, []), result(NPM, [])] }),
    expect: 1,
    says: 'no package scanned',
  },
  {
    name: 'one lockfile',
    report: JSON.stringify({ results: [result(CARGO, [{ name: 'clean-crate' }])] }),
    expect: 1,
    says: 'scanned 1 lockfiles, not 2',
  },
  { name: 'malformed JSON', report: '{"results": [', expect: 1, says: 'not JSON' },
  {
    name: 'lock-only crate',
    report: report([{ name: 'unbuilt-crate', vulns: [{ id: UNBUILT_ID }] }], []),
    expect: 0,
    says: [
      `osv scan: lock-only (not built): unbuilt-crate 1.0.0 ${UNBUILT_ID}`,
      'findings 1 accepted 0 failing 0 lock-only 1',
    ],
  },
  {
    name: 'the same finding on a built crate',
    report: report([{ name: 'advised-crate', vulns: [{ id: UNBUILT_ID }] }], []),
    expect: 1,
    says: `FAIL Cargo.lock advised-crate 1.0.0 ${UNBUILT_ID}`,
  },
  {
    name: 'empty crate list',
    report: report([], []),
    expect: 1,
    says: 'FAIL the cargo-deny crate list is empty',
    built: builtCrates('{}'),
  },
  {
    name: 'unreadable crate list',
    report: report([], []),
    expect: 1,
    says: 'FAIL the cargo-deny crate list is not JSON',
    built: builtCrates('error: no Cargo.lock'),
  },
];

// Far above what any case needs, far below an expression that backtracks.
const SLOW_MS = 10_000;

const failures: string[] = [];
try {
  for (const c of cases) {
    const started = performance.now();
    const outcome = check(c.report, root, c.built ?? BUILT);
    const problems: string[] = [];
    if (performance.now() - started > SLOW_MS) problems.push(`took over ${String(SLOW_MS)} ms`);
    if (outcome.code !== c.expect)
      problems.push(`exit ${String(outcome.code)}, expected ${String(c.expect)}`);
    const wanted = typeof c.says === 'string' ? [c.says] : c.says;
    for (const line of wanted)
      if (!outcome.out.includes(line)) problems.push(`no output holding "${line}"`);
    if (problems.length > 0) failures.push(`${c.name}: ${problems.join('; ')}`);
  }
} finally {
  rmSync(root, { recursive: true, force: true });
}
for (const failure of failures)
  process.stdout.write(`osv scan self-test: not as expected: ${failure}\n`);
const expected = cases.length - failures.length;
process.stdout.write(
  `osv scan self-test: cases ${String(cases.length)}, as expected ${String(expected)}\n`,
);
process.exitCode = cases.length > 0 && expected === cases.length ? 0 : 1;
