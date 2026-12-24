// Self-test of the wiring self-check: a literal clean workflow, step table,
// build script and tracked files, then one literal change per condition, each
// of which must be reported under that condition and no other. Banned words
// are written as parts joined at run time, so this file does not hold them.
//
//   node crates/launcher/scripts/wiring-check.selftest.ts
import {
  aggregateBlock,
  aggregateStatuses,
  checkWiring,
  NON_BLOCKING_JOBS,
  parseWorkflow,
  REQUIRED_JOB_NAMES,
  UnrecognisedShape,
} from './wiring-check.ts';
import type { RequiredJob, Workflow } from './wiring-check.ts';

const CHECKOUT = [
  '      - name: Check out the repository',
  '        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1',
  '        with:',
  '          persist-credentials: false',
].join('\n');

const job = (id: string, name: string, runsOn: string, tag: string): string =>
  [
    `  ${id}:`,
    `    name: ${name}`,
    `    runs-on: ${runsOn}`,
    '    timeout-minutes: 10',
    '    permissions:',
    '      contents: read',
    '    defaults:',
    '      run:',
    '        shell: bash',
    '    steps:',
    CHECKOUT,
    '      - name: Register problem matchers',
    '        run: echo "::add-matcher::.github/problem-matchers.json"',
    `      - name: Run the ${tag} rows`,
    `        run: ./scripts/ci-check.sh --job ${tag}`,
    '',
  ].join('\n');

// The pull-request-only dependency review, after the supply-chain job's call.
const REVIEW_IF = "        if: github.event_name == 'pull_request'\n";
const REVIEW_CONFIG = '          config-file: ./.github/dependency-review-config.yml\n';
const REVIEW_STEP = [
  '      - name: Review the dependency changes\n',
  REVIEW_IF,
  '        uses: actions/dependency-review-action@a1d282b36b6f3519aa1f3fc636f609c47dddb294 # v5.0.0\n',
  '        with:\n',
  REVIEW_CONFIG,
].join('');
const SUPPLY_CALL =
  '      - name: Run the supply-chain rows\n        run: ./scripts/ci-check.sh --job supply-chain\n';

const CLEAN_CI = [
  'name: CI',
  '',
  'on:',
  '  push:',
  '    branches: [main]',
  '  pull_request:',
  '  workflow_dispatch:',
  '  schedule:',
  "    - cron: '23 3 * * 1-6'",
  "    - cron: '23 3 * * 0'",
  '',
  'permissions: {}',
  '',
  'env:',
  '  CARGO_TERM_COLOR: never',
  '  NO_COLOR: "1"',
  '',
  'concurrency:',
  `  group: \${{ github.event_name == 'pull_request' && format('{0}-pr-{1}', github.workflow, github.ref) || format('{0}-run-{1}', github.workflow, github.run_id) }}`,
  `  cancel-in-progress: \${{ github.event_name == 'pull_request' }}`,
  '',
  '# A comment line.',
  'jobs:',
  job('rust', 'Windows rows', 'windows-2025-vs2026', 'rust'),
  job('rust-host', 'Host rows', 'ubuntu-24.04', 'rust-host'),
  job('frontend', 'Web rows', 'ubuntu-24.04', 'frontend'),
  job('release-audit', 'Release rows', 'ubuntu-24.04', 'release-audit'),
  `${job('supply-chain', 'Dependency rows', 'ubuntu-24.04', 'supply-chain')}${REVIEW_STEP}`,
  job('workflows', 'Workflow rows', 'ubuntu-24.04', 'workflows'),
  job('secrets', 'Scan rows', 'ubuntu-24.04', 'secrets'),
  '  aggregate:',
  '    name: Result of the needed CI jobs',
  '    if: always()',
  '    needs: [rust, rust-host, frontend, release-audit, supply-chain, workflows, secrets]',
  '    runs-on: ubuntu-24.04',
  '    timeout-minutes: 5',
  '    permissions: {}',
  '    defaults:',
  '      run:',
  '        shell: bash',
  '    steps:',
  "      - name: Check the needed jobs' results",
  '        env:',
  `          NEEDS_JSON: \${{ toJSON(needs) }}`,
  '        run: |',
  `          count=$(jq 'length' <<<"\${NEEDS_JSON}")`,
  `          failed=$(jq -r '[to_entries[] | select(.value.result != "success") | .key] | join(", ")' <<<"\${NEEDS_JSON}")`,
  `          if [ "\${count}" -lt 1 ]; then echo "no needed CI job reported a result"; exit 1; fi`,
  `          if [ -n "\${failed}" ]; then echo "needed CI jobs that did not succeed: \${failed}"; exit 1; fi`,
  '',
].join('\n');

const row = (name: string, tags: string, category: string, cmd: string): string =>
  ['row', name, tags, category, 'any', '-', '.', '-', '-', '-', 'none', '-', cmd].join('\t');

const CLEAN_LIST = [
  '#kind\tname\ttags\tcategory\ttarget\ttools\tdir\trequires\tevents\tpre\tcount\tzero\tcmd',
  row('fmt', 'rust', 'both', 'cargo fmt --all --check'),
  row('host clippy', 'rust-host', 'both', 'cargo clippy --locked -- -D warnings'),
  row('lint', 'frontend', 'both', 'node node_modules/eslint/bin/eslint.js .'),
  row('audit', 'release-audit', 'both', 'scripts/binary-audit.sh self-test'),
  row('deny', 'supply-chain', 'both', 'cargo deny --locked check'),
  row('actionlint', 'workflows', 'both', 'actionlint'),
  row('scan', 'secrets', 'both', 'gitleaks version'),
  'rows\t7',
  '',
].join('\n');

const PR_TEXT = [
  'name: PR text',
  'on:',
  '  pull_request:',
  '    types: [opened, edited, synchronize, reopened]',
  'permissions: {}',
  'env:',
  '  CARGO_TERM_COLOR: never',
  "  NO_COLOR: '1'",
  'concurrency:',
  `  group: pr-text-\${{ github.event.pull_request.number }}`,
  '  cancel-in-progress: true',
  'jobs:',
  job('pr-text', 'PR title, body and branch name', 'ubuntu-24.04', 'pr-text'),
].join('\n');

const PR_TEXT_ROW = row('pr text', 'pr-text', 'ci-only', 'node scripts/pr.ts');
const PR_TEXT_LIST = CLEAN_LIST.replace('rows\t7', () => `${PR_TEXT_ROW}\nrows\t8`);

const TWO_NAMES: readonly RequiredJob[] = [
  { file: 'ci.yml', job: 'aggregate', name: 'Result of the needed CI jobs' },
  { file: 'pr-text.yml', job: 'pr-text', name: 'PR title, body and branch name' },
];
// The cases built on ci.yml alone require only the aggregate job's name.
const AGGREGATE_ONLY = TWO_NAMES.slice(0, 1);

// Replaces `from` (which must occur exactly `times` times) with `to`.
const swap = (text: string, from: string, to: string, times = 1): string => {
  const found = text.split(from).length - 1;
  if (found !== times) throw new Error(`the literal "${from}" occurs ${found} times, not ${times}`);
  return text.replaceAll(from, () => to);
};

interface Case {
  readonly name: string;
  readonly files: Readonly<Record<string, string>>;
  readonly list?: string;
  readonly build?: string;
  // Tracked files besides the workflow files; replaces CLEAN_TRACKED's entry of the same path.
  readonly tracked?: Readonly<Record<string, string>>;
  readonly expect: readonly string[];
  // A part the counts line must hold.
  readonly counts?: string;
  // A part one failure message must hold.
  readonly message?: string;
  // The required job names; AGGREGATE_ONLY when absent.
  readonly required?: readonly RequiredJob[];
}

const j = (...parts: readonly string[]): string => parts.join('');

const CLEAN_BUILD = [
  '#!/usr/bin/env bash',
  '# Builds the release; cargo xwin reads the lock.',
  'cargo xwin build -p launcher --release \\',
  '  --target x86_64-pc-windows-msvc --locked',
  'TARGET_DIR=$(cargo metadata --no-deps --format-version 1 --locked | jq -r .target_directory)',
  '',
].join('\n');

const CLEAN_TRACKED: Readonly<Record<string, string>> = {
  'README.md': 'Lint and test gates: ./scripts/ci-check.sh (every check this machine can run).\n',
  'scripts/ci-check.sh': '#!/usr/bin/env bash\nnode node_modules/eslint/bin/eslint.js .\n',
  'CHANGELOG.md': j('- Replaced cargo-mach', 'ete with a rustc lint.\n'),
  'scripts/test-baselines/linux.list': j('overlay::tests::type_', 'mirrors_rust run\n'),
};

const ci = (text: string): Readonly<Record<string, string>> => ({
  '.github/workflows/ci.yml': text,
});

const conditionCases: readonly Case[] = [
  { name: 'the clean workflow passes', files: ci(CLEAN_CI), expect: [] },
  { name: 'no workflow file', files: {}, expect: ['empty'] },
  {
    name: 'no checkout',
    files: ci(
      swap(
        swap(
          CLEAN_CI,
          CHECKOUT,
          '      - name: Check out the repository\n        run: git --version',
          7,
        ),
        '    permissions:\n      contents: read\n',
        '    permissions: {}\n',
        7,
      ),
    ),
    expect: ['empty'],
  },
  {
    name: 'a runner call with an if',
    files: ci(
      swap(
        CLEAN_CI,
        '        run: ./scripts/ci-check.sh --job rust\n',
        '        if: always()\n        run: ./scripts/ci-check.sh --job rust\n',
      ),
    ),
    expect: ['runner call'],
  },
  {
    name: 'a call to a tag the table lacks',
    files: ci(swap(CLEAN_CI, '--job secrets', '--job secret')),
    expect: ['tag callers'],
  },
  {
    name: 'an aggregate without if: always()',
    files: ci(swap(CLEAN_CI, '    if: always()\n', '')),
    expect: ['aggregate'],
  },
  {
    name: 'a job-level if on a needed job',
    files: ci(
      swap(
        CLEAN_CI,
        '    name: Windows rows\n',
        "    name: Windows rows\n    if: github.event_name == 'push'\n",
      ),
    ),
    expect: ['job if'],
  },
  {
    name: 'a job without a timeout',
    files: ci(
      swap(
        CLEAN_CI,
        '    name: Scan rows\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n',
        '    name: Scan rows\n    runs-on: ubuntu-24.04\n',
      ),
    ),
    expect: ['job shape'],
  },
  {
    name: 'continue-on-error on a step',
    files: ci(
      swap(
        CLEAN_CI,
        '      - name: Run the frontend rows\n',
        '      - name: Say hello\n        run: echo hello\n        continue-on-error: true\n      - name: Run the frontend rows\n',
      ),
    ),
    expect: ['escape'],
  },
  {
    name: 'no workflow_dispatch trigger',
    files: ci(swap(CLEAN_CI, '  workflow_dispatch:\n', '')),
    expect: ['triggers'],
  },
  {
    name: 'colour left on',
    files: ci(swap(CLEAN_CI, '  NO_COLOR: "1"\n', '')),
    expect: ['colour'],
  },
  {
    name: 'a non-blocking row in a needed job',
    files: ci(CLEAN_CI),
    list: swap(
      CLEAN_LIST,
      row('scan', 'secrets', 'both', 'gitleaks version'),
      row('scan', 'secrets', 'non-blocking', 'gitleaks version'),
    ),
    expect: ['non-blocking'],
  },
  {
    name: 'an aggregate block that always passes',
    files: ci(
      swap(
        CLEAN_CI,
        `          if [ -n "\${failed}" ]; then echo "needed CI jobs that did not succeed: \${failed}"; exit 1; fi\n`,
        '          exit 0\n',
      ),
    ),
    expect: ['payloads'],
  },
  {
    name: 'an unrecognised key in another workflow',
    files: {
      ...ci(CLEAN_CI),
      '.github/workflows/other.yml':
        'name: Other\njobs:\n  one:\n    strategy:\n      fail-fast: false\n',
    },
    expect: ['shape'],
  },
  {
    name: 'an anchor in another workflow',
    files: { ...ci(CLEAN_CI), '.github/workflows/other.yml': 'name: &n Other\n' },
    expect: ['shape'],
  },
  {
    name: 'a step with its own timeout passes',
    files: ci(
      swap(
        CLEAN_CI,
        SUPPLY_CALL,
        SUPPLY_CALL.replace('        run:', '        timeout-minutes: 10\n        run:'),
      ),
    ),
    expect: [],
  },
  {
    name: 'the PR text workflow passes',
    files: { ...ci(CLEAN_CI), '.github/workflows/pr-text.yml': PR_TEXT },
    list: PR_TEXT_LIST,
    expect: [],
  },
  {
    name: 'a PR text workflow that an edited title does not re-run',
    files: {
      ...ci(CLEAN_CI),
      '.github/workflows/pr-text.yml': swap(
        PR_TEXT,
        'types: [opened, edited, synchronize, reopened]',
        'types: [opened, synchronize, reopened]',
      ),
    },
    list: PR_TEXT_LIST,
    expect: ['triggers'],
  },
];

// The five jobs that never gate a merge: two beta canaries, the freshness and
// the Scorecard report run weekly or by hand; the cache prune job runs on main
// after the jobs that save caches. The coverage job beside them does gate.
const WEEKLY = "'23 3 * * 0'";
const DAILY = "'23 3 * * 1-6'";
const ifLine = (cron: string): string =>
  `    if: github.event_name == 'workflow_dispatch' || github.event.schedule == ${cron}\n`;
const BETA_ENV = '    env:\n      RUSTUP_TOOLCHAIN: beta\n';
const TOKEN_ENV = `        env:\n          GH_TOKEN: \${{ github.token }}\n`;
const extraJob = (id: string, tag: string, head: string): string =>
  swap(
    job(id, `The ${id} job`, 'ubuntu-24.04', tag),
    `    name: The ${id} job\n`,
    `    name: The ${id} job\n${head}`,
  );
const CANARY_LINUX = extraJob('canary-linux', 'rust-host', `${ifLine(WEEKLY)}${BETA_ENV}`);
const CANARY_WINDOWS = extraJob('canary-windows', 'rust', `${ifLine(WEEKLY)}${BETA_ENV}`);
const FRESHNESS_CALL = '        run: ./scripts/ci-check.sh --job freshness\n';
const freshnessJob = (head: string): string =>
  swap(extraJob('freshness', 'freshness', head), FRESHNESS_CALL, `${TOKEN_ENV}${FRESHNESS_CALL}`);
const FRESHNESS = freshnessJob(ifLine(WEEKLY));
const COVERAGE = extraJob('coverage', 'coverage', '');
const PRUNE_IF =
  "    if: always() && github.ref == 'refs/heads/main' && github.event_name != 'pull_request'\n";
const PRUNE_NEEDS = '    needs: [rust, coverage]\n';
const READ_PERMS = '    permissions:\n      contents: read\n';
const PRUNE_PERMS = `${READ_PERMS}      actions: write\n`;
const PRUNE_CALL = '        run: ./scripts/ci-check.sh --job cache-prune\n';
const pruneJob = (
  head = `${PRUNE_IF}${PRUNE_NEEDS}`,
  perms = PRUNE_PERMS,
  token = TOKEN_ENV,
): string =>
  swap(
    swap(extraJob('cache-prune', 'cache-prune', head), READ_PERMS, perms),
    PRUNE_CALL,
    `${token}${PRUNE_CALL}`,
  );
const PRUNE = pruneJob();
const withWrite = (text: string): string => swap(text, READ_PERMS, PRUNE_PERMS);
const SCORECARD_PERMS = `${READ_PERMS}      actions: read\n`;
const scorecardJob = (head = ifLine(WEEKLY), perms = SCORECARD_PERMS): string =>
  swap(extraJob('scorecard', 'scorecard', head), READ_PERMS, perms);
const withActionsRead = swap(
  job('secrets', 'Scan rows', 'ubuntu-24.04', 'secrets'),
  READ_PERMS,
  SCORECARD_PERMS,
);

const NEEDS =
  '    needs: [rust, rust-host, frontend, release-audit, supply-chain, workflows, secrets]\n';
const FULL_NEEDS = swap(NEEDS, 'secrets]', 'secrets, coverage]');
const fullCi = (
  linux = CANARY_LINUX,
  windows = CANARY_WINDOWS,
  freshness = FRESHNESS,
  coverage = COVERAGE,
  prune = PRUNE,
  scorecard = scorecardJob(),
): string =>
  swap(
    swap(CLEAN_CI, NEEDS, coverage === '' ? NEEDS : FULL_NEEDS),
    '  aggregate:\n',
    `${linux}${windows}${freshness}${coverage}${prune}${scorecard}  aggregate:\n`,
  );

const FULL_LIST = swap(
  CLEAN_LIST,
  'rows\t7\n',
  [
    row('vite build', 'rust,coverage', 'both', 'node node_modules/vite/bin/vite.js build'),
    row('coverage report', 'coverage', 'ci-only', 'cargo llvm-cov --workspace --locked'),
    row('freshness report', 'freshness', 'non-blocking', 'node scripts/freshness.ts'),
    row('cache prune', 'cache-prune', 'non-blocking', 'node scripts/cache-prune.ts --delete'),
    row('scorecard self-test', 'scorecard,workflows', 'both', 'node scripts/s.selftest.ts'),
    row('scorecard summary', 'scorecard', 'non-blocking', 'node scripts/s.ts scorecard.json'),
    'rows\t13\n',
  ].join('\n'),
);
const full = (
  name: string,
  text: string,
  expect: readonly string[],
  extra: Partial<Case> = {},
): Case => ({ name, files: ci(text), list: FULL_LIST, expect, ...extra });

const OTHER_WORKFLOW = [
  'name: Other',
  '',
  'on:',
  '  workflow_dispatch:',
  '',
  'permissions: {}',
  '',
  'env:',
  '  CARGO_TERM_COLOR: never',
  '  NO_COLOR: "1"',
  '',
  'jobs:',
  job('extra', 'Extra', 'ubuntu-24.04', 'extra'),
].join('\n');

const SECRETS_JOB = job('secrets', 'Scan rows', 'ubuntu-24.04', 'secrets');
const IF_WEEKLY = ifLine(WEEKLY);
const DAILY_CANARY = extraJob('canary-windows', 'rust', `${ifLine(DAILY)}${BETA_ENV}`);
const UNLISTED_CANARY = extraJob(
  'canary-linux',
  'rust-host',
  `${ifLine("'23 4 * * 0'")}${BETA_ENV}`,
);
const SATURDAY_CANARY = extraJob('canary-windows', 'rust', `${ifLine("'23 3 * * 6'")}${BETA_ENV}`);
const WRAPPED_PRUNE_IF = `    if: \${{ ${PRUNE_IF.trim().slice('if: '.length)} }}\n`;
const WIDE_PRUNE_PERMS = swap(PRUNE_PERMS, 'contents: read', 'contents: write');
// A wrapper that never closes, padded so that trying every split of the spaces
// would run far past SLOW_MS.
const OPEN_WRAPPER = `    if: \${{${' '.repeat(100_000)}}\n`;

const nonBlockingCases: readonly Case[] = [
  full(
    'the cache prune if inside the expression wrapper',
    fullCi(
      undefined,
      undefined,
      undefined,
      undefined,
      pruneJob(`${WRAPPED_PRUNE_IF}${PRUNE_NEEDS}`),
    ),
    [],
  ),
  full(
    'an if of 100000 spaces in a wrapper that never closes',
    fullCi(undefined, undefined, freshnessJob(OPEN_WRAPPER)),
    ['job if'],
  ),
  full('the five non-blocking jobs pass', fullCi(), [], { counts: 'non-blocking jobs 5' }),
  full(
    'the aggregate needing scorecard',
    swap(fullCi(), FULL_NEEDS, swap(FULL_NEEDS, 'secrets,', 'secrets, scorecard,')),
    ['aggregate'],
  ),
  full(
    'scorecard without an if',
    fullCi(undefined, undefined, undefined, undefined, undefined, scorecardJob('')),
    ['job if'],
  ),
  full(
    'scorecard whose if is another expression',
    fullCi(
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      scorecardJob("    if: github.event_name == 'schedule'\n"),
    ),
    ['job if'],
  ),
  full(
    'scorecard with id-token: write',
    fullCi(
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      scorecardJob(undefined, `${SCORECARD_PERMS}      id-token: write\n`),
    ),
    ['permissions'],
  ),
  full(
    'scorecard without actions: read',
    fullCi(
      undefined,
      undefined,
      undefined,
      undefined,
      undefined,
      scorecardJob(undefined, READ_PERMS),
    ),
    ['permissions'],
  ),
  full(
    'actions: read on a job that is not scorecard',
    swap(fullCi(), job('secrets', 'Scan rows', 'ubuntu-24.04', 'secrets'), withActionsRead),
    ['permissions'],
  ),
  full(
    'the aggregate needing canary-linux',
    swap(fullCi(), FULL_NEEDS, swap(FULL_NEEDS, 'secrets,', 'secrets, canary-linux,')),
    ['aggregate'],
  ),
  full('the aggregate needing coverage', fullCi(), [], { counts: 'needs 8' }),
  full('the aggregate not needing coverage', swap(fullCi(), FULL_NEEDS, NEEDS), ['aggregate'], {
    message: 'missing coverage,',
  }),
  full('a coverage row that never fails its job', fullCi(), ['non-blocking'], {
    list: swap(FULL_LIST, 'coverage\tci-only', 'coverage\tnon-blocking'),
  }),
  full('freshness without an if', fullCi(undefined, undefined, freshnessJob('')), ['job if']),
  full('a canary whose if names the daily cron line', fullCi(undefined, DAILY_CANARY), ['job if']),
  full('a canary whose if names a cron absent from on.schedule', fullCi(UNLISTED_CANARY), [
    'job if',
  ]),
  full(
    'the two canaries naming different weekly crons',
    swap(
      fullCi(undefined, SATURDAY_CANARY),
      `    - cron: ${DAILY}\n`,
      "    - cron: '23 3 * * 6'\n",
    ),
    ['job if'],
  ),
  full(
    'a canary whose if is another expression',
    fullCi(
      extraJob('canary-linux', 'rust-host', `    if: github.event_name == 'schedule'\n${BETA_ENV}`),
    ),
    ['job if'],
  ),
  full(
    'coverage with an if',
    fullCi(undefined, undefined, undefined, extraJob('coverage', 'coverage', IF_WEEKLY)),
    ['job if'],
  ),
  full(
    'the toolchain override in the host Rust job',
    swap(fullCi(), '    name: Host rows\n', `    name: Host rows\n${BETA_ENV}`),
    ['escape'],
  ),
  full('the toolchain override in a job of another workflow', fullCi(), ['escape'], {
    files: {
      ...ci(fullCi()),
      '.github/workflows/other.yml': swap(
        OTHER_WORKFLOW,
        '    name: Extra\n',
        `    name: Extra\n${BETA_ENV}`,
      ),
    },
    list: swap(FULL_LIST, 'rows\t13\n', `${row('extra', 'extra', 'both', 'true')}\nrows\t14\n`),
  }),
  full(
    'the toolchain override for every job of ci.yml',
    swap(fullCi(), '  NO_COLOR: "1"\n', '  NO_COLOR: "1"\n  RUSTUP_TOOLCHAIN: beta\n'),
    ['escape'],
  ),
  // The freshness row joins the rust tag: rust gains a non-blocking row, so it
  // may have only one caller, and that row is now called by a needed job.
  full(
    'a freshness row that also carries the rust tag',
    fullCi(),
    ['tag callers', 'non-blocking'],
    {
      list: swap(
        FULL_LIST,
        row('freshness report', 'freshness', 'non-blocking', 'node scripts/freshness.ts'),
        row('freshness report', 'freshness,rust', 'non-blocking', 'node scripts/freshness.ts'),
      ),
    },
  ),
  // The Windows Rust job's one call moves to coverage: coverage has two blocking
  // callers, and rust keeps only its canary.
  full(
    'the coverage tag also called by the Windows Rust job',
    swap(
      fullCi(),
      job('rust', 'Windows rows', 'windows-2025-vs2026', 'rust'),
      job('rust', 'Windows rows', 'windows-2025-vs2026', 'coverage'),
    ),
    ['tag callers'],
  ),
  full(
    'the coverage tag in the table with no caller',
    fullCi(undefined, undefined, undefined, ''),
    ['tag callers'],
  ),
  full(
    'the job token on the freshness checkout',
    fullCi(undefined, undefined, swap(FRESHNESS, `${CHECKOUT}\n`, `${CHECKOUT}\n${TOKEN_ENV}`)),
    ['permissions'],
  ),
  full(
    'the job token on the coverage runner call',
    fullCi(
      undefined,
      undefined,
      undefined,
      swap(
        COVERAGE,
        '        run: ./scripts/ci-check.sh --job coverage\n',
        `${TOKEN_ENV}        run: ./scripts/ci-check.sh --job coverage\n`,
      ),
    ),
    ['permissions'],
  ),
  full(
    'a freshness runner call without the job token',
    fullCi(undefined, undefined, extraJob('freshness', 'freshness', IF_WEEKLY)),
    ['permissions'],
  ),
  full(
    'the aggregate needing cache-prune',
    swap(fullCi(), FULL_NEEDS, swap(FULL_NEEDS, 'secrets,', 'secrets, cache-prune,')),
    ['aggregate'],
  ),
  full(
    'the cache prune job without an if',
    fullCi(undefined, undefined, undefined, undefined, pruneJob(PRUNE_NEEDS)),
    ['job if'],
  ),
  full(
    'the cache prune job with the weekly if',
    fullCi(undefined, undefined, undefined, undefined, pruneJob(IF_WEEKLY)),
    ['job if'],
  ),
  full(
    'the cache prune if on the coverage job',
    fullCi(undefined, undefined, undefined, extraJob('coverage', 'coverage', PRUNE_IF)),
    ['job if'],
  ),
  full(
    'actions: write on the coverage job',
    fullCi(undefined, undefined, undefined, withWrite(COVERAGE)),
    ['permissions'],
  ),
  full(
    'actions: write on a needed job',
    swap(fullCi(), job('secrets', 'Scan rows', 'ubuntu-24.04', 'secrets'), withWrite(SECRETS_JOB)),
    ['permissions'],
  ),
  full(
    'the cache prune job with contents: write',
    fullCi(undefined, undefined, undefined, undefined, pruneJob(undefined, WIDE_PRUNE_PERMS)),
    ['permissions'],
  ),
  full(
    'the cache prune job with a second write scope',
    fullCi(
      undefined,
      undefined,
      undefined,
      undefined,
      pruneJob(undefined, `${PRUNE_PERMS}      pull-requests: write\n`),
    ),
    ['permissions'],
  ),
  full(
    'the cache prune job without actions: write',
    fullCi(undefined, undefined, undefined, undefined, pruneJob(undefined, READ_PERMS)),
    ['permissions'],
  ),
  full(
    'a cache prune runner call without the job token',
    fullCi(undefined, undefined, undefined, undefined, pruneJob(undefined, undefined, '')),
    ['permissions'],
  ),
];

// The checker's own list of required job names, against literal workflows.
const withPrText = (ciText: string): Readonly<Record<string, string>> => ({
  ...ci(ciText),
  '.github/workflows/pr-text.yml': PR_TEXT,
});
const requiredCases: readonly Case[] = [
  {
    name: 'the required names on the aggregate and PR text jobs pass',
    files: withPrText(CLEAN_CI),
    list: PR_TEXT_LIST,
    required: REQUIRED_JOB_NAMES,
    expect: [],
    counts: 'required job names 2 of 2',
  },
  {
    name: 'the aggregate job renamed',
    files: withPrText(
      swap(CLEAN_CI, '    name: Result of the needed CI jobs\n', '    name: Needed jobs\n'),
    ),
    list: PR_TEXT_LIST,
    required: REQUIRED_JOB_NAMES,
    expect: ['names'],
    message:
      'the required job name "Result of the needed CI jobs" should be the name of ci.yml job aggregate alone; it is the name of 0 jobs (none)',
    counts: 'required job names 1 of 2',
  },
  {
    name: 'the PR text job name also on a ci.yml job',
    files: withPrText(
      swap(CLEAN_CI, '    name: Scan rows\n', '    name: PR title, body and branch name\n'),
    ),
    list: PR_TEXT_LIST,
    required: REQUIRED_JOB_NAMES,
    expect: ['names'],
    message:
      'the required job name "PR title, body and branch name" should be the name of pr-text.yml job pr-text alone; it is the name of 2 jobs (ci.yml job secrets, pr-text.yml job pr-text)',
  },
  {
    name: 'no PR text workflow',
    files: ci(CLEAN_CI),
    required: REQUIRED_JOB_NAMES,
    expect: ['names'],
    message:
      'the required job name "PR title, body and branch name" should be the name of pr-text.yml job pr-text alone; there is no pr-text.yml',
  },
  {
    name: 'an empty list of required job names',
    files: withPrText(CLEAN_CI),
    list: PR_TEXT_LIST,
    required: [],
    expect: ['names'],
    counts: 'required job names 0 of 0',
  },
];

const statusCache = new Map<string, Promise<number[] | null>>();

const statusesFor = (workflows: readonly Workflow[]): Promise<number[] | null> => {
  const block = aggregateBlock(workflows);
  const key = block ?? '';
  const cached = statusCache.get(key) ?? aggregateStatuses(block);
  statusCache.set(key, cached);
  return cached;
};

// Far above what any case needs, far below an expression that backtracks.
const SLOW_MS = 10_000;

const runCase = async (c: Case): Promise<string | null> => {
  const workflows: Workflow[] = [];
  const unrecognised: string[] = [];
  for (const [file, text] of Object.entries(c.files)) {
    try {
      workflows.push(parseWorkflow(text, file));
    } catch (error: unknown) {
      if (!(error instanceof UnrecognisedShape)) throw error;
      unrecognised.push(error.message);
    }
  }
  const tracked = { ...CLEAN_TRACKED, ...c.files, ...c.tracked };
  const statuses = await statusesFor(workflows);
  const started = performance.now();
  const result = checkWiring({
    workflows,
    unrecognised,
    listText: c.list ?? CLEAN_LIST,
    aggregateStatuses: statuses,
    requiredNames: c.required ?? AGGREGATE_ONLY,
    buildScript: c.build ?? CLEAN_BUILD,
    trackedFiles: Object.entries(tracked).map(([file, text]) => ({ path: file, text })),
  });
  if (performance.now() - started > SLOW_MS) return `${c.name}: took over ${SLOW_MS} ms`;
  const got = [...new Set(result.failures.map((failure) => failure.condition))].toSorted((a, b) =>
    a.localeCompare(b),
  );
  const want = c.expect.toSorted((a, b) => a.localeCompare(b));
  const countsOk = c.counts === undefined || result.counts.includes(c.counts);
  const messageOk =
    c.message === undefined ||
    result.failures.some((failure) => failure.message.includes(c.message ?? ''));
  if (countsOk && messageOk && got.join('|') === want.join('|')) return null;
  const detail = result.failures.map((failure) => failure.message).join('; ');
  return `${c.name}: reported [${got.join(', ')}], expected [${want.join(', ')}] (${detail}; ${result.counts})`;
};

const constantCases = (): (string | null)[] => [
  JSON.stringify(REQUIRED_JOB_NAMES) === JSON.stringify(TWO_NAMES)
    ? null
    : 'the required job names are not the two the branch rules require',
  NON_BLOCKING_JOBS.join('|') ===
  ['canary-linux', 'canary-windows', 'freshness', 'cache-prune', 'scorecard'].join('|')
    ? null
    : 'the non-blocking job list is not the two canaries, the freshness report, the cache prune and the Scorecard report',
];

const WORKFLOWS_JOB = job('workflows', 'Workflow rows', 'ubuntu-24.04', 'workflows');
const secretsJob = (from: string, to: string): Readonly<Record<string, string>> =>
  ci(swap(CLEAN_CI, SECRETS_JOB, swap(SECRETS_JOB, from, to)));
const PERMS = '    permissions:\n      contents: read\n';
const MATCHER = '      - name: Register problem matchers\n';
const CALL_SECRETS = '        run: ./scripts/ci-check.sh --job secrets\n';

const withReview = (from: string, to: string): Readonly<Record<string, string>> =>
  ci(swap(CLEAN_CI, REVIEW_STEP, swap(REVIEW_STEP, from, to)));
const WITHOUT_REVIEW = swap(CLEAN_CI, REVIEW_STEP, '');
const review = ['dependency review'];

const reviewCases: readonly Case[] = [
  {
    name: 'the dependency review after the supply-chain call',
    files: ci(CLEAN_CI),
    expect: [],
  },
  { name: 'no dependency review step', files: ci(WITHOUT_REVIEW), expect: review },
  {
    name: 'the dependency review with another if',
    files: withReview(REVIEW_IF, "        if: github.event_name != 'push'\n"),
    expect: review,
  },
  {
    name: 'the dependency review without its config file',
    files: withReview(REVIEW_CONFIG, '          fail-on-severity: low\n'),
    expect: review,
  },
  {
    name: 'the dependency review in another job',
    files: ci(swap(WITHOUT_REVIEW, SECRETS_JOB, `${SECRETS_JOB}${REVIEW_STEP}`)),
    expect: review,
  },
  {
    name: 'the dependency review before the runner call',
    files: ci(swap(CLEAN_CI, `${SUPPLY_CALL}${REVIEW_STEP}`, `${REVIEW_STEP}${SUPPLY_CALL}`)),
    expect: review,
  },
];

const lockedCases: readonly Case[] = [
  {
    name: 'the clean build script and rows are counted',
    files: ci(CLEAN_CI),
    expect: [],
    counts: 'cargo invocations 4',
  },
  {
    name: 'a row without --locked',
    files: ci(CLEAN_CI),
    list: swap(
      CLEAN_LIST,
      'cargo clippy --locked -- -D warnings',
      'cargo clippy --workspace -- -D warnings',
    ),
    expect: ['locked'],
  },
  {
    name: 'a build.sh line without --locked',
    files: ci(CLEAN_CI),
    build: 'cargo xwin build --release\n',
    expect: ['locked'],
  },
  {
    name: 'no cargo call anywhere',
    files: ci(CLEAN_CI),
    list: swap(
      swap(CLEAN_LIST, 'cargo clippy --locked -- -D warnings', 'true'),
      'cargo deny --locked check',
      'true',
    ),
    build: '#!/usr/bin/env bash\necho nothing to build\n',
    expect: ['locked'],
  },
];

const permissionCases: readonly Case[] = [
  {
    name: 'top-level contents: read',
    files: ci(swap(CLEAN_CI, 'permissions: {}\n\nenv:', 'permissions:\n  contents: read\n\nenv:')),
    expect: ['permissions'],
  },
  {
    name: 'a job with no permissions block',
    files: secretsJob(PERMS, ''),
    expect: ['permissions'],
  },
  {
    name: 'contents: write',
    files: secretsJob(PERMS, '    permissions:\n      contents: write\n'),
    expect: ['permissions'],
  },
  {
    name: 'permissions: write-all',
    files: secretsJob(PERMS, '    permissions: write-all\n'),
    expect: ['permissions'],
  },
  {
    name: 'permissions: read-all',
    files: secretsJob(PERMS, '    permissions: read-all\n'),
    expect: ['permissions'],
  },
  {
    name: 'an extra scope',
    files: secretsJob(PERMS, '    permissions:\n      contents: read\n      pull-requests: read\n'),
    expect: ['permissions'],
  },
  {
    name: 'contents: read without a checkout',
    files: secretsJob(
      CHECKOUT,
      '      - name: Check out the repository\n        run: git --version',
    ),
    expect: ['permissions'],
  },
  {
    name: 'an aggregate job with a scope',
    files: ci(
      swap(
        CLEAN_CI,
        '    timeout-minutes: 5\n    permissions: {}\n',
        `    timeout-minutes: 5\n${PERMS}`,
      ),
    ),
    expect: ['aggregate', 'permissions'],
  },
  {
    name: 'a checkout that keeps the credentials',
    files: secretsJob('        with:\n          persist-credentials: false\n', ''),
    expect: ['permissions'],
  },
  {
    name: 'the job token on a setup step',
    files: secretsJob(
      MATCHER,
      `${MATCHER}        env:\n          GH_TOKEN: \${{ github.token }}\n`,
    ),
    expect: ['permissions'],
  },
  {
    name: 'a secrets. expression',
    files: secretsJob(
      CALL_SECRETS,
      `        env:\n          KEY: \${{ ${j('sec', 'rets')}.KEY }}\n${CALL_SECRETS}`,
    ),
    expect: ['permissions'],
  },
  {
    name: 'the job token on the workflow-lint call',
    files: ci(
      swap(
        CLEAN_CI,
        WORKFLOWS_JOB,
        swap(
          WORKFLOWS_JOB,
          '        run: ./scripts/ci-check.sh --job workflows\n',
          `        env:\n          GH_TOKEN: \${{ github.token }}\n        run: ./scripts/ci-check.sh --job workflows\n`,
        ),
      ),
    ),
    expect: [],
    counts: 'token steps 1',
  },
];

// The two allowed uploads: the audited exe, and a failed start's evidence.
const UPLOAD_USES =
  '        uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9\n';
const EXE_STEP = [
  '      - name: Hand over the exe\n',
  UPLOAD_USES,
  '        with:\n',
  '          name: app-smoke-exe\n',
  '          path: release/launcher.exe\n',
  '          if-no-files-found: error\n',
  '          retention-days: 1\n',
  '          overwrite: true\n',
].join('');
const EVIDENCE_IF = "        if: failure() && runner.environment == 'github-hosted'\n";
const EVIDENCE_STEP = [
  '      - name: Keep the evidence\n',
  EVIDENCE_IF,
  UPLOAD_USES,
  '        with:\n',
  '          name: app-smoke-evidence\n',
  `          path: \${{ runner.temp }}/app-smoke\n`,
  '          retention-days: 3\n',
  '          overwrite: true\n',
].join('');
const RUST_JOB = job('rust', 'Windows rows', 'windows-2025-vs2026', 'rust');
const AUDIT_JOB = job('release-audit', 'Release rows', 'ubuntu-24.04', 'release-audit');
const SMOKE_JOB = job('app-smoke', 'Built app rows', 'windows-2025-vs2026', 'app-smoke');
const uploadCi = (audit: string, smoke: string): string =>
  swap(
    swap(CLEAN_CI, AUDIT_JOB, `${AUDIT_JOB}${audit}${SMOKE_JOB}${smoke}`),
    'needs: [rust,',
    'needs: [app-smoke, rust,',
  );
const UPLOADING_CI = uploadCi(EXE_STEP, EVIDENCE_STEP);
const UPLOADING_OTHER = swap(
  PR_TEXT,
  job('pr-text', 'PR title, body and branch name', 'ubuntu-24.04', 'pr-text'),
  `${job('release-audit', 'Other rows', 'ubuntu-24.04', 'other')}${EXE_STEP}`,
);
const upload = (name: string, text: string, expect = ['artifact upload']): Case => ({
  name,
  files: ci(text),
  list: `${CLEAN_LIST}${row('built app', 'app-smoke', 'ci-only', 'node scripts/smoke.ts')}\n`,
  expect,
});

const uploadCases: readonly Case[] = [
  upload('the exe for one day and the evidence of a failure', UPLOADING_CI, []),
  upload('the evidence step in the audit job', uploadCi(EVIDENCE_STEP, '')),
  upload('the exe step in the app-smoke job', uploadCi('', EXE_STEP)),
  upload('the exe step in another job', swap(UPLOADING_CI, RUST_JOB, `${RUST_JOB}${EXE_STEP}`)),
  upload('the exe step twice in its job', uploadCi(`${EXE_STEP}${EXE_STEP}`, EVIDENCE_STEP)),
  upload('the exe as a download', swap(UPLOADING_CI, 'name: app-smoke-exe', 'name: launcher')),
  upload('the whole release folder', swap(UPLOADING_CI, 'release/launcher.exe', 'release')),
  upload('the exe without a retention', swap(UPLOADING_CI, '          retention-days: 1\n', '')),
  upload('the exe for two days', swap(UPLOADING_CI, 'retention-days: 1', 'retention-days: 2')),
  upload(
    'the exe with one more option',
    swap(
      UPLOADING_CI,
      '          retention-days: 1\n',
      '          retention-days: 1\n          archive: false\n',
    ),
  ),
  upload('the evidence of another folder', swap(UPLOADING_CI, '}}/app-smoke', '}}')),
  upload(
    'the evidence without a retention',
    swap(UPLOADING_CI, '          retention-days: 3\n', ''),
  ),
  upload(
    'the evidence for thirty days',
    swap(UPLOADING_CI, 'retention-days: 3', 'retention-days: 30'),
  ),
  upload('the evidence of every run', swap(UPLOADING_CI, EVIDENCE_IF, '')),
  upload(
    'the evidence from any runner',
    swap(UPLOADING_CI, EVIDENCE_IF, '        if: failure()\n'),
  ),
  upload(
    "somebody else's upload action",
    uploadCi(swap(EXE_STEP, 'uses: actions/', 'uses: someone/'), EVIDENCE_STEP),
  ),
  upload('an upload in a comment', `${UPLOADING_CI}# actions/upload-artifact\n`),
  upload(
    'an upload in capitals',
    swap(
      UPLOADING_CI,
      RUST_JOB,
      `${RUST_JOB}${swap(EXE_STEP, 'upload-artifact', 'Upload-Artifact')}`,
    ),
  ),
  {
    name: 'the exe step in another workflow',
    files: { ...ci(CLEAN_CI), '.github/workflows/other.yml': UPLOADING_OTHER },
    list: `${CLEAN_LIST}${row('other', 'other', 'both', 'true')}\n`,
    expect: ['artifact upload'],
  },
  {
    name: 'an upload in a workflow the parser refuses',
    files: ci(CLEAN_CI),
    tracked: { '.github/workflows/extra.yml': 'uses: actions/upload-artifact@v7\n' },
    expect: ['artifact upload'],
  },
  {
    name: 'an upload outside a workflow',
    files: ci(CLEAN_CI),
    tracked: { 'scripts/notes.txt': 'upload-artifact\n' },
    expect: [],
  },
];

const banned = (
  name: string,
  tracked: Readonly<Record<string, string>>,
  expect: readonly string[],
): Case => ({
  name,
  files: ci(CLEAN_CI),
  tracked,
  expect,
});
const hit = ['banned text'];

const bannedCases: readonly Case[] = [
  banned(
    'a fetching front door in the runner',
    { 'scripts/ci-check.sh': j('np', 'x eslint .\n') },
    hit,
  ),
  banned(
    'a bin link in the runner',
    { 'scripts/ci-check.sh': j('node_modules/', '.bin/eslint .\n') },
    hit,
  ),
  banned(
    'a heap flag in a workflow',
    { '.github/workflows/extra.yml': j('env:\n  NODE_', 'OPTIONS: x\n') },
    hit,
  ),
  ...[
    j('mir', 'rors CI'),
    j('the same ', 'checks'),
    j('same as ', 'CI'),
    j('pari', 'ty'),
    j('safe to ', 'push'),
    j('ALL ', 'GREEN'),
    j('the shipped ', 'artifact'),
    j('users actually ', 'download'),
  ].map((claim) => banned(`the claim "${claim}"`, { 'README.md': `The gate ${claim}.\n` }, hit)),
  banned(
    'the retired tool in a source file',
    { 'crates/launcher/src/a.rs': j('// cargo-mach', 'ete\n') },
    hit,
  ),
  banned('an advisory tool in a script', { 'scripts/extra.sh': j('cargo ', 'audit\n') }, hit),
  banned(
    'a lockfile linter in a workflow',
    { '.github/workflows/extra.yml': j('run: lockfile-', 'lint\n') },
    hit,
  ),
  banned(
    'signature checks in the runner',
    { 'scripts/ci-check.sh': j('npm audit ', 'signatures\n') },
    hit,
  ),
  {
    name: 'an advisory tool in a row',
    files: ci(CLEAN_CI),
    list: swap(CLEAN_LIST, 'gitleaks version', j('cargo ', 'audit')),
    expect: hit,
  },
  banned(
    'a fetching front door outside its scope',
    { 'crates/launcher/src/a.ts': j('// np', 'x\n') },
    [],
  ),
  banned('a claim outside its scope', { 'crates/launcher/src/a.ts': j('// all ', 'green\n') }, []),
  banned(
    'an advisory tool outside its scope',
    { 'crates/launcher/notes.md': j('cargo ', 'audit\n') },
    [],
  ),
];

const cases = [
  ...conditionCases,
  ...nonBlockingCases,
  ...requiredCases,
  ...lockedCases,
  ...permissionCases,
  ...reviewCases,
  ...uploadCases,
  ...bannedCases,
];
const results = [...(await Promise.all(cases.map((c) => runCase(c)))), ...constantCases()];
const failures = results.filter((line) => line !== null);
for (const failure of failures)
  process.stdout.write(`wiring self-check self-test: not as expected: ${failure}\n`);
const total = results.length;
process.stdout.write(
  `wiring self-check self-test: cases ${total}, as expected ${total - failures.length}\n`,
);
process.exitCode = total > 0 && failures.length === 0 ? 0 : 1;
