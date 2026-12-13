// Runs the Imre-compiled infer.py (a WASI 0.2 component, transpiled by jco)
// with the weights and test digits in an in-memory filesystem at /data.
import { _setFileData } from "@bytecodealliance/preview2-shim/filesystem";
import { _setArgs, _setStdout, _setStderr } from "@bytecodealliance/preview2-shim/cli";

const out = document.getElementById("out");
const show = (id, text) => { document.getElementById(id).textContent = text; };

function lines(sink) {
  const decoder = new TextDecoder();
  return {
    write(bytes) { sink(decoder.decode(bytes, { stream: true })); },
    flush() {},
    blockingFlush() {},
  };
}

async function fetchBytes(name) {
  const response = await fetch(name);
  if (!response.ok) throw new Error(`${name}: ${response.status}`);
  return new Uint8Array(await response.arrayBuffer());
}

let text = "";
try {
  const files = ["mnist.safetensors", "digits.u8", "labels.u8"];
  const data = await Promise.all(files.map((f) => fetchBytes(`data/${f}`)));
  const dir = {};
  files.forEach((f, i) => { dir[f] = { source: data[i] }; });
  _setFileData({ dir: { data: { dir } } });
  _setArgs(["infer", "/data"]);
  _setStdout(lines((s) => { text += s; out.textContent = text; }));
  _setStderr(lines((s) => { text += s; out.textContent = text; }));

  const { run } = await import("./component/infer.js");
  const start = performance.now();
  try {
    run.run();
  } catch (e) {
    // wasi:cli/exit with status 0 surfaces as an exception in the shim.
    if (!(e && e.exitError && e.code === 0)) throw e;
  }
  const end = performance.now();
  show("run", `${(end - start).toFixed(0)} ms`);
  show("first", `${end.toFixed(0)} ms`);
  const bytes = performance.getEntriesByType("resource")
    .concat(performance.getEntriesByType("navigation"))
    .reduce((n, r) => n + (r.transferSize || 0), 0);
  show("bytes", bytes ? `${(bytes / 1024).toFixed(0)} KB` : "–");
  document.title = "MNIST: done";
} catch (e) {
  out.textContent = `${text}\n${e && e.stack ? e.stack : e}`;
  document.title = "MNIST: error";
}
