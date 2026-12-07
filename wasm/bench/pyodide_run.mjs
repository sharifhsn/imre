// Run a Python file under Pyodide in Node: node pyodide_run.mjs <pyodide dir> <program.py>
// Prints the program's stdout only; timing is measured outside by hyperfine.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
const [dir, program] = process.argv.slice(2);
const { loadPyodide } = await import(pathToFileURL(`${dir}/pyodide.mjs`).href);
const out = [];
const pyodide = await loadPyodide({
  indexURL: dir + "/",
  stdout: (line) => out.push(line),
  stderr: (line) => process.stderr.write(line + "\n"),
});
await pyodide.loadPackagesFromImports(readFileSync(program, "utf8"));
try {
  await pyodide.runPythonAsync(readFileSync(program, "utf8"));
} finally {
  process.stdout.write(out.map((l) => l + "\n").join(""));
}
