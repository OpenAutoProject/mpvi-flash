// One command for every platform: put the freshly built sidecar where
// electron-builder's extraResources picks it up.
import { chmod, copyFile, mkdir } from 'node:fs/promises';
import path from 'node:path';

const name = process.platform === 'win32' ? 'mpvi-flash.exe' : 'mpvi-flash';
const source = path.resolve('..', 'target', 'release', name);
const target = path.resolve('resources', name);

await mkdir(path.dirname(target), { recursive: true });
await copyFile(source, target);
// A copy does not always keep the mode, and the zip needs it executable.
if (process.platform !== 'win32') await chmod(target, 0o755);
console.log(`sidecar: ${source} -> ${target}`);
