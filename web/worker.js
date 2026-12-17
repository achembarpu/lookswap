const encoder = new TextEncoder();
const decoder = new TextDecoder();

// The WASI reactor needs randomness for preset IDs and a clock for Little CMS.
// This host provides no environment variables, open descriptors, or directories.
async function instantiate(module) {
  const badFile = () => 8; // WASI EBADF
  let memory;
  const data = () => new DataView(memory.buffer);
  const { exports } = await WebAssembly.instantiate(module, {
    wasi_snapshot_preview1: {
      random_get(ptr, length) {
        const bytes = new Uint8Array(memory.buffer, ptr, length);
        for (let offset = 0; offset < length; offset += 65536) {
          crypto.getRandomValues(bytes.subarray(offset, offset + 65536));
        }
        return 0;
      },
      clock_time_get(clock, _precision, ptr) {
        if (clock !== 0 && clock !== 1) return 28; // WASI EINVAL
        const ms = clock === 0 ? Date.now() : performance.now();
        data().setBigUint64(ptr, BigInt(Math.floor(ms * 1e6)), true);
        return 0;
      },
      environ_get: () => 0,
      environ_sizes_get(count, size) {
        data().setUint32(count, 0, true);
        data().setUint32(size, 0, true);
        return 0;
      },
      fd_close: badFile,
      fd_fdstat_get: badFile,
      fd_fdstat_set_flags: badFile,
      fd_prestat_dir_name: badFile,
      fd_prestat_get: badFile,
      fd_read: badFile,
      fd_seek: badFile,
      fd_write: badFile,
      path_open: badFile,
      path_remove_directory: badFile,
      path_unlink_file: badFile,
      proc_exit(code) { throw new Error(`The conversion engine exited (${code}).`); },
    },
  });
  memory = exports.memory;
  exports._initialize();
  return exports;
}

const engine = (async () => {
  const url = new URL('./converter.wasm', import.meta.url);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`Could not load the conversion engine (${response.status}).`);
  const mime = response.headers.get('content-type')?.split(';')[0];
  const module = mime === 'application/wasm'
    ? await WebAssembly.compileStreaming(response)
    : await WebAssembly.compile(await response.arrayBuffer());
  await instantiate(module);
  return module;
})();
engine.then(() => postMessage({ ready: true }), error => postMessage({ startupError: error.message }));

self.onmessage = async ({ data: { files, target, title } }) => {
  try {
    // Use a fresh instance so large batches can release the reactor's linear memory.
    const wasm = await instantiate(await engine);
    const copy = bytes => {
      const ptr = wasm.allocate(bytes.length);
      new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
      return ptr;
    };
    for (const { path, file } of files) {
      const name = encoder.encode(path);
      const bytes = new Uint8Array(await file.arrayBuffer());
      if (!wasm.add_file(copy(name), name.length, copy(bytes), bytes.length)) {
        throw new Error(`Could not add ${path}. Check for duplicate or invalid file names.`);
      }
    }
    const settings = encoder.encode(JSON.stringify({ target, title }));
    const ptr = wasm.run(copy(settings), settings.length);
    const details = JSON.parse(decoder.decode(new Uint8Array(wasm.memory.buffer, ptr, wasm.details_len())));
    if (details.error) throw new Error(details.error);
    const bytes = new Uint8Array(wasm.memory.buffer, wasm.download_ptr(), wasm.download_len()).slice();
    postMessage({ ...details, bytes }, [bytes.buffer]);
  } catch (error) {
    postMessage({ error: error.message });
  }
};
