// Written by `spark build --web`. Fetches the game, brings back what the player saved, then starts the engine.
import init, {
  spark_web_begin, spark_web_add_file, spark_web_save_name, spark_web_restore, spark_web_start,
} from './spark_web.js';

const status = document.getElementById('spark-status');
const bar = document.querySelector('#spark-bar div');

function fail(error) {
  document.body.classList.remove('running');
  document.body.classList.add('failed');
  status.textContent = error instanceof Error ? error.message : String(error);
  console.error(error);
}

async function get(url, name = url) {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${name}: ${response.status} ${response.statusText}`);
  return response;
}

// The engine comes compressed. A server that says so (`Content-Encoding`) has made the browser unpack it already.
async function fetchEngine() {
  const packed = await (await get('./spark_web_bg.wasm.gz')).arrayBuffer();
  const [first, second] = new Uint8Array(packed, 0, 2);
  if (first !== 0x1f || second !== 0x8b) return packed;
  return new Response(new Blob([packed]).stream().pipeThrough(new DecompressionStream('gzip'))).arrayBuffer();
}

// Several files at once: one after another a game of many small files takes minutes on a far server.
async function fetchGame(files, done) {
  const waiting = files.values();
  const worker = async () => {
    for (const name of waiting) {
      const response = await get('./game/' + name.split('/').map(encodeURIComponent).join('/'), name);
      spark_web_add_file(name, new Uint8Array(await response.arrayBuffer()));
      done();
    }
  };
  await Promise.all(Array.from({ length: 8 }, worker));
}

// The player's files. Every game has its own database, so games of one site do not see each other.
const asked = (request) => new Promise((ok, no) => {
  request.onsuccess = () => ok(request.result);
  request.onerror = () => no(request.error);
});

async function openFiles(name) {
  try {
    const open = indexedDB.open('spark:' + name, 1);
    open.onupgradeneeded = () => open.result.createObjectStore('files');
    const db = await asked(open);
    const store = db.transaction('files').objectStore('files');
    const [names, contents] = await Promise.all([asked(store.getAllKeys()), asked(store.getAll())]);
    names.forEach((file, i) => spark_web_restore(file, contents[i]));
    return (file, bytes) => {
      const change = db.transaction('files', 'readwrite');
      change.onabort = () => console.error(`'${file}' could not be saved:`, change.error);
      const files = change.objectStore('files');
      if (bytes === undefined) files.delete(file);
      else files.put(bytes, file);
    };
  } catch (error) {
    // Private windows of some browsers have no database.
    console.warn('this browser keeps no data, so nothing is saved after the page is closed:', error);
    return () => {};
  }
}

async function main() {
  if (!navigator.gpu) {
    throw new Error('This game needs WebGPU. Open it over https in a new version of Chrome, Edge, Safari or Firefox.');
  }
  const [wasm, files] = await Promise.all([
    fetchEngine(),
    get('./files.json').then((r) => r.json()),
  ]);
  await init({ module_or_path: wasm });
  // The C/C++ global constructors (Luau's flag registry) run exactly once, here.
  spark_web_begin();
  let count = 0;
  await fetchGame(files, () => { bar.style.width = `${(++count / files.length) * 100}%`; });
  const keep = await openFiles(spark_web_save_name());
  document.body.classList.add('running');
  spark_web_start('main.luau', keep);
}

main().catch(fail);
