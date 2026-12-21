// No WASI filesystem, environment, or subprocess access. The host sends source.
export async function createEngine(bytes) {
  const crypto = globalThis.crypto ?? (await import("node:crypto")).webcrypto;
  const badFd = () => 8; // WASI EBADF
  const memory = () => new DataView(instance.exports.memory.buffer);
  let signal;
  const { instance } = await WebAssembly.instantiate(bytes, {
    microlite: { cancelled: () => Atomics.load(signal, 0) },
    wasi_snapshot_preview1: {
      fd_read: badFd, fd_write: badFd, fd_close: badFd, fd_seek: badFd,
      fd_fdstat_get: badFd, fd_fdstat_set_flags: badFd,
      fd_prestat_get: badFd, fd_prestat_dir_name: badFd,
      environ_get: () => 0,
      environ_sizes_get(count, size) {
        memory().setUint32(count, 0, true);
        memory().setUint32(size, 0, true);
        return 0;
      },
      // WASI seeds Rust's hash tables. Web Crypto accepts up to 64 KiB per call.
      random_get(ptr, length) {
        const bytes = new Uint8Array(instance.exports.memory.buffer, ptr, length);
        for (let i = 0; i < length; i += 65536) crypto.getRandomValues(bytes.subarray(i, i + 65536));
        return 0;
      },
      clock_time_get(id, precision, out) {
        const ms = id === 0 ? Date.now() : performance.now();
        memory().setBigUint64(out, BigInt(Math.floor(ms * 1e6)), true);
        return 0;
      },
      proc_exit(code) { throw new Error("Microlite exited with code " + code); }
    }
  });

  const wasm = instance.exports;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  const load = ["loadSdkCache", "loadProjectCache", "loadGraphCache"];
  const finish = ["finishSdkCache", "finishProjectCache", "finishGraphCache"];
  return (request, cancellation) => {
    // Keep binary snapshots out of the JSON protocol.
    // Extra JSON-RPC fields must never turn an editor message into a host call.
    const op = request.method === undefined && request.jsonrpc === undefined ? request.op : undefined;
    const saving = finish.indexOf(op);
    if (saving >= 0) {
      const size = wasm.finish_cache(saving);
      const result = size ? new Uint8Array(wasm.memory.buffer, wasm.response_buffer(), size).slice() : null;
      return { id: request.id, result };
    }
    const loading = load.indexOf(op);
    const payload = loading >= 0 ? request.params : encoder.encode(JSON.stringify(request));
    const ptr = wasm.request_buffer(payload.length);
    new Uint8Array(wasm.memory.buffer, ptr, payload.length).set(payload);
    if (loading >= 0) {
      wasm.load_cache(loading);
      return { id: request.id, result: null };
    }
    signal = cancellation instanceof Int32Array ? cancellation : undefined;
    const host = op !== undefined;
    const length = host ? wasm.host_operation() : wasm.dispatch(!!signal);
    signal = undefined;
    if (host && request.id == null) return null;
    if (!length) {
      if (host) return { id: request.id, error: { message: "Invalid host operation: " + request.op } };
      return null;
    }
    const response = new Uint8Array(wasm.memory.buffer, wasm.response_buffer(), length);
    const result = JSON.parse(decoder.decode(response));
    return host ? { id: request.id, result } : result;
  };
}
