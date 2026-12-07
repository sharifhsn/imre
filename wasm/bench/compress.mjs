// Print "<raw> <gzip -9> <brotli q11>" byte counts for each file argument,
// one line per file, then a TOTAL line. Node's zlib provides both codecs.
import { readFileSync } from "node:fs";
import { gzipSync, brotliCompressSync, constants } from "node:zlib";

let total = [0, 0, 0];
for (const file of process.argv.slice(2)) {
  const data = readFileSync(file);
  const sizes = [
    data.length,
    gzipSync(data, { level: 9 }).length,
    brotliCompressSync(data, {
      params: {
        [constants.BROTLI_PARAM_QUALITY]: 11,
        [constants.BROTLI_PARAM_SIZE_HINT]: data.length,
      },
    }).length,
  ];
  total = total.map((t, i) => t + sizes[i]);
  console.log(sizes.join(" ") + " " + file);
}
console.log(total.join(" ") + " TOTAL");
