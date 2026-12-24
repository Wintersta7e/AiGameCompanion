// How app-smoke.ts reaches Windows and the program's pages: a PowerShell child
// for windows, keys and processes, and WebView2's debugging port for a page.
import { spawn, type ChildProcess, type ChildProcessByStdio } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:net';
import path from 'node:path';
import { createInterface } from 'node:readline';
import type { Readable, Writable } from 'node:stream';
import { setTimeout as pause } from 'node:timers/promises';
import {
  debuggingArgument,
  errorSaid,
  labelsSaid,
  targetsSaid,
  type PortPolicy,
} from './app-smoke-checks.ts';

const HELPER = path.join(import.meta.dirname, 'app-smoke.ps1');
/** How long one answer of the helper or of a page may take. */
const ANSWER_MS = 30_000;

/** The PowerShell that every Windows has; the stand-in's program too. */
export const POWERSHELL = path.win32.join(
  process.env['SystemRoot'] ?? String.raw`C:\Windows`,
  String.raw`System32\WindowsPowerShell\v1.0\powershell.exe`,
);
const helperArgs = (...more: readonly string[]): string[] => [
  '-NoProfile',
  '-NonInteractive',
  '-ExecutionPolicy',
  'Bypass',
  '-File',
  HELPER,
  ...more,
];

/** Look again and again until `look` finds something; null once the limit has passed. */
export const until = async <T>(
  limitMs: number,
  look: () => Promise<T | null> | T | null,
): Promise<T | null> => {
  const end = Date.now() + limitMs;
  const again = async (): Promise<T | null> => {
    const seen = await look();
    if (seen !== null || Date.now() >= end) return seen;
    await pause(150);
    return again();
  };
  return again();
};

/** What `look` still finds wrong when the limit has passed; null as soon as nothing is. */
export const problemAfter = async (
  limitMs: number,
  look: () => Promise<string | null> | string | null,
): Promise<string | null> => {
  const seen: { last: string | null } = { last: null };
  await until(limitMs, async () => {
    seen.last = await look();
    return seen.last === null ? true : null;
  });
  return seen.last;
};

const inTime = async <T>(answer: Promise<T>, what: string): Promise<T> => {
  const limit = new AbortController();
  const late = async (): Promise<never> => {
    await pause(ANSWER_MS, null, { signal: limit.signal });
    throw new Error(`${what} gave no answer`);
  };
  try {
    return await Promise.race([answer, late()]);
  } finally {
    limit.abort();
  }
};

export interface ListedProcess {
  readonly id: number;
  readonly name: string;
  readonly born: string;
}
export interface ListedWindow {
  readonly hwnd: number;
  readonly title: string;
  readonly visible: boolean;
  readonly minimized: boolean;
}

type Helper = ChildProcessByStdio<Writable, Readable, null>;

/** The helper child: one request at a time, one line each way. */
export class Desk {
  readonly #child: Helper;
  readonly #lines: AsyncIterator<string>;

  public constructor() {
    this.#child = spawn(POWERSHELL, helperArgs(), { stdio: ['pipe', 'pipe', 'inherit'] });
    this.#lines = createInterface({ input: this.#child.stdout })[Symbol.asyncIterator]();
  }

  async #ask(...request: readonly unknown[]): Promise<unknown[]> {
    this.#child.stdin.write(`${JSON.stringify(request)}\n`);
    const line = await inTime(this.#lines.next(), `the Windows helper (${String(request[0])})`);
    if (line.done === true) throw new Error('the Windows helper ended');
    const answer = JSON.parse(line.value) as { values: unknown[]; error?: string };
    if (answer.error !== undefined) throw new Error(`the Windows helper: ${answer.error}`);
    return answer.values;
  }

  public async foreground(): Promise<number> {
    const [owner] = await this.#ask('foreground');
    return Number(owner);
  }

  public async windows(pid: number): Promise<ListedWindow[]> {
    return (await this.#ask('windows', pid)) as ListedWindow[];
  }

  public async front(hwnd: number): Promise<void> {
    await this.#ask('front', hwnd);
  }

  /** Press a chord for `pid`; an error, and no key, when another process owns the foreground. */
  public async press(pid: number, chord: string): Promise<void> {
    const [owner] = await this.#ask('press', pid, chord);
    if (owner !== pid)
      throw new Error(`no key was sent: process ${String(owner)} owns the foreground, not ${pid}`);
  }

  public async type(pid: number, letters: string): Promise<void> {
    if (letters === '') return;
    await this.press(pid, letters.charAt(0));
    await this.type(pid, letters.slice(1));
  }

  /** 0 when the capture's kind of graphics device can be made, else Windows' error. */
  public async graphics(): Promise<number> {
    const [result] = await this.#ask('graphics');
    return Number(result);
  }

  public async picture(file: string): Promise<void> {
    await this.#ask('picture', file);
  }

  public async autostart(name: string): Promise<boolean> {
    const [isListed] = await this.#ask('autostart', name);
    return isListed === true;
  }

  /** Write the policy; an error, and no change, when the program has one or this is a PC. */
  public async setPolicy({ program, argument }: PortPolicy): Promise<void> {
    await this.#ask('set-policy', program, argument);
  }

  public async removePolicy({ program }: PortPolicy): Promise<void> {
    await this.#ask('remove-policy', program);
  }

  /** Whether a WebView2 process that `pid` started has the port in its command line. */
  public async portGiven(pid: number, port: number): Promise<string> {
    const [answer] = await this.#ask('port-given', pid, debuggingArgument(port));
    return String(answer);
  }

  public async tree(pid: number): Promise<ListedProcess[]> {
    return (await this.#ask('tree', pid)) as ListedProcess[];
  }

  public async alive(listed: readonly ListedProcess[]): Promise<ListedProcess[]> {
    return (await this.#ask('alive', listed)) as ListedProcess[];
  }

  /** End these processes and wait until they are gone. */
  public async end(listed: readonly ListedProcess[]): Promise<void> {
    await this.#ask('end', listed);
    const gone = await until(15_000, async () => {
      const left = await this.alive(listed);
      return left.length === 0 ? true : null;
    });
    if (gone === null) throw new Error('a process of the test did not end');
  }

  public close(): void {
    this.#child.stdin.end();
  }
}

/** The window that stands in for a game: a program of its own that reports what is typed into it. */
export class StandIn {
  readonly #child: ChildProcess;
  public text = '';
  public hwnd: number | null = null;

  public constructor() {
    const child = spawn(POWERSHELL, helperArgs('-Window'), {
      stdio: ['ignore', 'pipe', 'inherit'],
    });
    this.#child = child;
    createInterface({ input: child.stdout }).on('line', (line) => {
      if (line.startsWith('hwnd ')) this.hwnd = Number(line.slice('hwnd '.length));
      if (line.startsWith('text ')) this.text = line.slice('text '.length);
    });
  }

  public get pid(): number {
    return this.#child.pid ?? 0;
  }

  public close(): void {
    this.#child.kill();
  }
}

interface Target {
  readonly type: string;
  readonly webSocketDebuggerUrl: string;
}
/** The page that was looked for, or what was seen in its place. */
type Look = { readonly page: Page } | { readonly page: null; readonly seen: string };

/** One page of the program, over WebView2's debugging port. */
export class Page {
  static async #connect(address: string): Promise<Page> {
    const socket = new WebSocket(address);
    await inTime(once(socket, 'open'), 'a page');
    return new Page(socket);
  }

  /** The page of the window `label`. None is no error: the program may still be starting. */
  public static async find(port: number, label: string): Promise<Look> {
    let targets: Target[];
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json`);
      targets = (await response.json()) as Target[];
    } catch (error: unknown) {
      return { page: null, seen: `the request to the port failed: ${errorSaid(error)}` };
    }
    const listed = targetsSaid(targets.map((target) => target.type));
    try {
      const pages = await Promise.all(
        targets
          .filter((target) => target.type === 'page')
          .map((target) => Page.#connect(target.webSocketDebuggerUrl)),
      );
      const labels = await Promise.all(
        pages.map((page) =>
          page.evaluate('window.__TAURI_INTERNALS__?.metadata?.currentWindow?.label ?? null'),
        ),
      );
      const wanted = labels.indexOf(label);
      for (const [at, page] of pages.entries()) if (at !== wanted) page.close();
      const page = pages[wanted];
      return page ? { page } : { page: null, seen: `${listed}; ${labelsSaid(labels)}` };
    } catch (error: unknown) {
      return { page: null, seen: `${listed}; reading a label failed: ${errorSaid(error)}` };
    }
  }

  readonly #socket: WebSocket;
  #requests = 0;

  private constructor(socket: WebSocket) {
    this.#socket = socket;
  }

  async #answer(id: number): Promise<PageAnswer> {
    const [event] = (await once(this.#socket, 'message')) as [MessageEvent];
    const answer = JSON.parse(String(event.data)) as PageAnswer;
    return answer.id === id ? answer : this.#answer(id);
  }

  /** The value of a JavaScript expression in the page. One at a time. */
  public async evaluate(expression: string): Promise<unknown> {
    this.#requests += 1;
    const id = this.#requests;
    const params = { expression, awaitPromise: true, returnByValue: true };
    this.#socket.send(JSON.stringify({ id, method: 'Runtime.evaluate', params }));
    const { result, error } = await inTime(this.#answer(id), 'the page');
    const failure = error?.message ?? result?.exceptionDetails?.exception?.description;
    if (failure !== undefined) throw new Error(`the page: ${failure}`);
    return result?.result?.value;
  }

  /** Click the first element of `selector`, or the one of them whose text is `text`. */
  public async click(selector: string, text: string | null = null): Promise<void> {
    const clicked = await until(10_000, async () =>
      (await this.evaluate(`(() => {
        const wanted = ${JSON.stringify(text)};
        const found = [...document.querySelectorAll(${JSON.stringify(selector)})]
          .find((e) => !e.disabled && (wanted === null || e.textContent.trim() === wanted));
        found?.click();
        return found !== undefined;
      })()`)) === true
        ? true
        : null,
    );
    if (clicked === null) throw new Error(`the page has no ${text ?? selector} to click`);
  }

  public close(): void {
    this.#socket.close();
  }
}
interface PageAnswer {
  readonly id: number;
  readonly error?: { readonly message: string };
  readonly result?: {
    readonly result?: { readonly value?: unknown };
    readonly exceptionDetails?: { readonly exception?: { readonly description?: string } };
  };
}

/** A port nobody listens on now. */
export const freePort = async (): Promise<number> => {
  const server = createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const address = server.address();
  server.close();
  await once(server, 'close');
  if (address === null || typeof address === 'string') throw new Error('no free port');
  return address.port;
};

/**
 * Start the program under test. Not with `windowsHide`: that hides its first window too.
 * The port is told by the policy or else by the variable, never by both: WebView2's
 * reference says the registry is read only while none of its variables exist.
 */
export const startProgram = (
  exe: string,
  port: number,
  tools: string,
  policy: PortPolicy | null,
): ChildProcess => {
  // Only the stand-in for Claude, Node, and what Windows itself has.
  const system = path.win32.join(process.env['SystemRoot'] ?? String.raw`C:\Windows`, 'System32');
  const kept = Object.entries(process.env).filter(([name]) => name.toUpperCase() !== 'PATH');
  return spawn(exe, [], {
    cwd: tools,
    stdio: 'ignore',
    env: {
      ...Object.fromEntries(kept),
      PATH: [tools, path.dirname(process.execPath), system].join(';'),
      ...(policy === null && { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: debuggingArgument(port) }),
    },
  });
};
