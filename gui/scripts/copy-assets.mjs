// The renderer's HTML and CSS are load-bearing at runtime, so they land next to
// the compiled script instead of being reached across directories.
import { copyFile, mkdir } from 'node:fs/promises';

const out = new URL('../build/renderer/', import.meta.url);
await mkdir(out, { recursive: true });
for (const name of ['index.html', 'styles.css']) {
  await copyFile(new URL(`../src/renderer/${name}`, import.meta.url), new URL(name, out));
}
