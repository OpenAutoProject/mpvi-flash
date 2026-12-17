import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { EventEmitter } from 'node:events';
import readline from 'node:readline';

/** An error the service reported; `code` is the documented API code. */
export class ServiceError extends Error {
  readonly code: MpviErrorCode;

  constructor(code: MpviErrorCode, message: string) {
    super(message);
    this.name = 'ServiceError';
    this.code = code;
  }
}

export interface ServiceClientOptions {
  command: string;
  args?: string[];
  cwd?: string;
  env?: NodeJS.ProcessEnv;
}

export interface ExitInfo {
  code?: number | null;
  signal?: string | null;
  error?: Error;
}

interface Pending {
  resolve: (data: unknown) => void;
  reject: (error: unknown) => void;
  onProgress?: (event: MpviProgress) => void;
}

/** One line of the wire format, before it is narrowed by `type`. */
interface ReplyLine {
  type?: 'progress' | 'result' | 'error';
  id: number;
  ok?: boolean;
  data?: unknown;
  code?: MpviErrorCode;
  message?: string;
  percent?: number;
  stage?: string;
  segment?: string;
}

/**
 * One NDJSON request in flight at a time per call, many concurrently.
 * `request` resolves with the result payload and rejects with ServiceError.
 */
export class ServiceClient extends EventEmitter {
  readonly command: string;
  readonly args: string[];

  private readonly cwd?: string;
  private readonly env?: NodeJS.ProcessEnv;
  private child: ChildProcessWithoutNullStreams | null = null;
  private nextId = 1;
  private readonly pending = new Map<number, Pending>();

  constructor({ command, args = [], cwd, env }: ServiceClientOptions) {
    super();
    this.command = command;
    this.args = args;
    this.cwd = cwd;
    this.env = env;
  }

  override on(event: 'stderr', listener: (text: string) => void): this;
  override on(event: 'exit', listener: (info: ExitInfo) => void): this;
  override on(event: 'protocol-error', listener: (line: string) => void): this;
  // EventEmitter's own signature; the overloads above are the typed surface.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  override on(event: string, listener: (...args: any[]) => void): this {
    return super.on(event, listener);
  }

  start(): void {
    if (this.child) return;
    const child = spawn(this.command, this.args, {
      cwd: this.cwd,
      env: this.env,
      stdio: ['pipe', 'pipe', 'pipe'],
    }) as ChildProcessWithoutNullStreams;
    this.child = child;
    readline.createInterface({ input: child.stdout }).on('line', (line) => this.handleLine(line));
    // Diagnostics are human noise; stdout is protocol only.
    child.stderr.on('data', (chunk: Buffer) => this.emit('stderr', chunk.toString()));
    child.stdout.on('error', () => {});
    child.stdin.on('error', () => {});
    child.on('error', (error) => {
      this.child = null;
      this.rejectAll(error);
      this.emit('exit', { error });
    });
    child.on('exit', (code, signal) => {
      if (this.child !== child) return;
      this.child = null;
      this.rejectAll(new Error(`the flash service exited (${signal ?? code})`));
      this.emit('exit', { code, signal });
    });
  }

  request<T = unknown>(
    method: string,
    params: Record<string, unknown> = {},
    onProgress?: (event: MpviProgress) => void,
  ): Promise<T> {
    const child = this.child;
    if (!child) return Promise.reject(new Error('the flash service is not running'));
    const id = this.nextId++;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (data: unknown) => void, reject, onProgress });
      const line = `${JSON.stringify({ id, method, params })}\n`;
      child.stdin.write(line, (error) => {
        if (!error) return;
        this.pending.delete(id);
        reject(error);
      });
    });
  }

  stop(): void {
    const child = this.child;
    this.child = null;
    this.rejectAll(new Error('the flash service was stopped'));
    if (!child) return;
    child.stdin.end();
    child.kill();
  }

  private handleLine(line: string): void {
    if (!line.trim()) return;
    let payload: ReplyLine;
    try {
      payload = JSON.parse(line) as ReplyLine;
    } catch {
      this.emit('protocol-error', line);
      return;
    }
    const entry = this.pending.get(payload.id);
    if (!entry) return;
    if (payload.type === 'progress') {
      entry.onProgress?.({
        percent: payload.percent ?? 0,
        stage: payload.stage ?? '',
        message: payload.message ?? '',
        ...(payload.segment === undefined ? {} : { segment: payload.segment }),
      });
      return;
    }
    this.pending.delete(payload.id);
    if (payload.type === 'result' && payload.ok) {
      entry.resolve(payload.data);
    } else if (payload.type === 'error') {
      entry.reject(
        new ServiceError(payload.code ?? 'ApiError', payload.message ?? 'request failed'),
      );
    } else {
      entry.reject(new Error(`unexpected reply: ${JSON.stringify(payload)}`));
    }
  }

  private rejectAll(error: unknown): void {
    const pending = [...this.pending.values()];
    this.pending.clear();
    for (const entry of pending) entry.reject(error);
  }
}
